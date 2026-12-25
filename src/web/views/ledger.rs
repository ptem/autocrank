use super::shell::{PageChrome, page_shell};
use super::ui::card_kind_code;
use crate::graph::excerpt_status_glyph;
use crate::markdown::{escape_html, render_markdown_in_workspace};
use crate::model::Convention;
use crate::workspace::{ThreadData, Workspace};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Serialize)]
struct ConvCardRef {
    thread: String,
    id: String,
    kind: &'static str,
    title: String,
    href: String,
}

#[derive(Serialize)]
struct ConvExcerptRef {
    source_id: String,
    source_title: String,
    slug: String,
    title: String,
    href: String,
    status_code: &'static str,
    status_tone: &'static str,
}

#[derive(Serialize)]
struct ConvShadowedShared {
    raw_symbol_tex: String,
    symbol_tex: String,
    symbol_html: String,
    definition_tex: String,
    definition_html: String,
    source_notation_tex: String,
    source_notation_html: String,
    macro_cmd: Option<String>,
    macro_exp: Option<String>,
    tex: Option<String>,
    expanded_tex: Option<String>,
    typst: Option<String>,
    expanded_typst: Option<String>,
    origin: Option<String>,
}

#[derive(Serialize)]
struct ConvItemPayload {
    key: String,
    /// `"shared"` | `"thread"` | `"override"`
    scope: &'static str,
    anchor: String,
    raw_symbol_tex: String,
    symbol_tex: String,
    symbol_html: String,
    definition_tex: String,
    definition_html: String,
    source_notation_tex: String,
    source_notation_html: String,
    macro_cmd: Option<String>,
    macro_exp: Option<String>,
    tex: Option<String>,
    expanded_tex: Option<String>,
    typst: Option<String>,
    expanded_typst: Option<String>,
    origin: Option<String>,
    shadowed_shared: Option<ConvShadowedShared>,
    cards: Vec<ConvCardRef>,
    excerpts: Vec<ConvExcerptRef>,
    used_by_conventions: Vec<String>,
}

#[derive(Serialize)]
struct SourceSummary {
    id: String,
    title: String,
    href: String,
}

#[derive(Clone, Serialize)]
struct LedgerConflictRef {
    label: String,
    href: String,
}

#[derive(Serialize)]
struct LedgerConflictPayload {
    /// `"default"` | `"symbol"`
    kind: &'static str,
    key: String,
    left_label: String,
    left_value: String,
    left_anchor: Option<String>,
    right_label: String,
    right_value: String,
    right_href: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    cited_refs: Vec<LedgerConflictRef>,
    mount: Option<String>,
    stem: Option<String>,
    suggested_alias: Option<String>,
}

#[derive(Serialize)]
struct CoreDefaultAxisPayload {
    key: &'static str,
    values: &'static [&'static str],
    summary: &'static str,
}

#[derive(Serialize)]
struct AmbientScopePayload {
    root_assumptions: String,
    root_assumptions_html: String,
    thread_assumptions: String,
    replace_root: bool,
    effective_assumptions_html: String,
    root_defaults: BTreeMap<String, String>,
    thread_defaults: BTreeMap<String, String>,
    effective_defaults: BTreeMap<String, String>,
    thread_active_cards: usize,
    thread_locked_cards: usize,
    root_active_cards: usize,
    root_locked_cards: usize,
    conflicts: Vec<LedgerConflictPayload>,
    core_axes: Vec<CoreDefaultAxisPayload>,
}

#[derive(Serialize)]
struct LedgerPayload {
    thread_slug: String,
    read_only: bool,
    threads: Vec<String>,
    sources: Vec<SourceSummary>,
    spools: Vec<SourceSummary>,
    ambient: AmbientScopePayload,
    items: Vec<ConvItemPayload>,
}

use super::ledger_sym::{render_convention_entry_symbol_html, substitute_tex_arg_placeholders};

fn origin_mount_name(origin: Option<&str>) -> Option<&str> {
    let raw = origin?.trim().strip_prefix('@')?;
    let (mount, _) = raw.split_once('/')?;
    if mount.is_empty() { None } else { Some(mount) }
}

fn short_source_title(citation: &str, id: &str) -> String {
    let trimmed = citation.trim();
    if trimmed.is_empty() {
        return id.to_string();
    }
    if trimmed.chars().count() <= 54 {
        return trimmed.to_string();
    }
    let prefix: String = trimmed.chars().take(51).collect();
    format!("{prefix}...")
}

fn build_shadowed(
    key: &str,
    cv: &Convention,
    ws: &Workspace,
    thread_slug: &str,
    is_static: bool,
) -> ConvShadowedShared {
    let maybe_rewrite = |html: String| -> String {
        if is_static {
            crate::markdown::rewrite_html_links(&html, 3)
        } else {
            html
        }
    };
    let src_tex = cv
        .source_notation
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let src_html = if src_tex.is_empty() {
        String::new()
    } else {
        maybe_rewrite(render_markdown_in_workspace(&src_tex, ws, thread_slug))
    };
    let disp_sym = cv.display_symbol(key);
    let eff_mac = cv.effective_tex_macro(key);
    ConvShadowedShared {
        raw_symbol_tex: cv.symbol.clone(),
        symbol_tex: disp_sym,
        symbol_html: render_convention_entry_symbol_html(cv, key),
        definition_tex: cv.definition.clone(),
        definition_html: maybe_rewrite(render_markdown_in_workspace(
            &cv.definition,
            ws,
            thread_slug,
        )),
        source_notation_tex: src_tex,
        source_notation_html: src_html,
        macro_cmd: eff_mac.as_ref().map(|(k, _)| k.clone()),
        macro_exp: eff_mac.as_ref().map(|(_, v)| v.clone()),
        tex: cv.tex.clone(),
        expanded_tex: cv.expanded_tex.clone(),
        typst: cv.typst.clone(),
        expanded_typst: cv.expanded_typst.clone(),
        origin: cv.origin.clone(),
    }
}

fn render_initial_row(it: &ConvItemPayload, is_selected: bool) -> String {
    let k_esc = escape_html(&it.key);
    let anchor_esc = escape_html(&it.anchor);
    let mut cls = String::from("conv-entry");
    if is_selected {
        cls.push_str(" is-selected");
    }
    if it.scope == "override" {
        cls.push_str(" is-override");
    }

    let macro_html = it
        .macro_cmd
        .as_deref()
        .map(|cmd| {
            format!(
                r#"<span class="conv-entry-macro">{}</span>"#,
                escape_html(cmd)
            )
        })
        .unwrap_or_default();

    let scope_cue = match it.scope {
        "override" => r#"<span class="conv-entry-ovr">override</span>"#,
        "thread" => r#"<span class="conv-entry-local">local</span>"#,
        _ => "",
    };

    let mut flag_code = "";
    let mut flag_cls = "";
    for ex in &it.excerpts {
        if ex.status_tone == "err" {
            flag_code = ex.status_code;
            flag_cls = "err";
            break;
        }
        if ex.status_tone == "warn" && flag_code.is_empty() {
            flag_code = ex.status_code;
            flag_cls = "warn";
        }
    }
    let flag_html = if flag_code.is_empty() {
        String::new()
    } else {
        format!(r#"<span class="conv-flag {flag_cls}">{flag_code}</span>"#)
    };

    let origin_cue = origin_mount_name(it.origin.as_deref())
        .map(|m| {
            format!(
                r#"<span class="conv-entry-origin">from @{}</span>"#,
                escape_html(m)
            )
        })
        .unwrap_or_default();

    let total = it.cards.len() + it.excerpts.len() + it.used_by_conventions.len();
    let ex_word = if it.excerpts.len() == 1 {
        "excerpt"
    } else {
        "excerpts"
    };
    let usage_label = if total == 0 {
        "unused".to_string()
    } else if it.cards.is_empty() && it.excerpts.is_empty() {
        if it.used_by_conventions.len() == 1 {
            format!("via {}", it.used_by_conventions[0])
        } else {
            format!("in {} macros", it.used_by_conventions.len())
        }
    } else if it.excerpts.is_empty() {
        format!(
            "{} {}",
            it.cards.len(),
            if it.cards.len() == 1 { "card" } else { "cards" }
        )
    } else if it.cards.is_empty() {
        format!("{} {ex_word}", it.excerpts.len())
    } else {
        format!(
            "{} {} · {} {ex_word}",
            it.cards.len(),
            if it.cards.len() == 1 { "card" } else { "cards" },
            it.excerpts.len()
        )
    };
    let usage_cls = if total == 0 {
        "conv-entry-usage is-unused"
    } else {
        "conv-entry-usage"
    };

    let src_line = if it.source_notation_html.is_empty() {
        String::new()
    } else {
        format!(
            r#"<div class="conv-rosetta-line">{}</div>"#,
            it.source_notation_html
        )
    };

    let exp_line = it
        .expanded_tex
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|e| {
            format!(
                r#"<div class="conv-entry-exp subtle">${}$</div>"#,
                escape_html(&substitute_tex_arg_placeholders(e))
            )
        })
        .unwrap_or_default();

    format!(
        r#"<div id="{anchor_esc}" class="{cls}" data-conv-key="{k_esc}" role="button" tabindex="0">
  <div class="conv-entry-gutter">
    <div class="conv-entry-sym" data-ac-notation-fixed="compact">{sym}</div>
    <div class="conv-entry-meta">
      <span class="conv-entry-key">{k_esc}</span>{macro_html}{scope_cue}{origin_cue}
    </div>
  </div>
  <div class="conv-entry-body">
    <div class="conv-entry-top">
      <div class="conv-entry-def">{def}</div>
      <div class="{usage_cls}">{flag_html}<span>{usage_label}</span></div>
    </div>
    {exp_line}{src_line}
  </div>
</div>"#,
        sym = it.symbol_html,
        def = it.definition_html,
    )
}

fn build_ledger_items_and_sources(
    ws: &Workspace,
    td: &ThreadData,
    is_static: bool,
) -> (Vec<ConvItemPayload>, Vec<SourceSummary>) {
    let link_for = |abs: String| -> String {
        if is_static {
            format!("../../../{}/index.html", abs.trim_start_matches('/'))
        } else if abs.starts_with("/library") {
            format!(
                "{abs}?t={}",
                crate::web::types::percent_encode_query(&td.slug)
            )
        } else {
            abs
        }
    };

    // Index all Library excerpts referencing conventions (`key -> Vec<ConvExcerptRef>`)
    let mut excerpts_by_key: BTreeMap<String, Vec<ConvExcerptRef>> = BTreeMap::new();
    let mut active_sources: BTreeMap<String, SourceSummary> = BTreeMap::new();
    for (sid, ex_map) in &ws.library.excerpts {
        let src_title = ws
            .library
            .index
            .sources
            .get(sid)
            .map(|s| short_source_title(&s.citation, sid))
            .unwrap_or_else(|| sid.clone());
        let src_href = link_for(format!("/library/{sid}"));
        for (ex_slug, ex_doc) in ex_map {
            if ex_doc.frontmatter.conventions.is_empty() {
                continue;
            }
            let glyph = excerpt_status_glyph(&ws.library, sid, ex_slug, ex_doc);
            let ex_href = link_for(format!("/library/{sid}/e/{ex_slug}"));
            for ck in &ex_doc.frontmatter.conventions {
                active_sources
                    .entry(sid.clone())
                    .or_insert_with(|| SourceSummary {
                        id: sid.clone(),
                        title: src_title.clone(),
                        href: src_href.clone(),
                    });
                excerpts_by_key
                    .entry(ck.clone())
                    .or_default()
                    .push(ConvExcerptRef {
                        source_id: sid.clone(),
                        source_title: src_title.clone(),
                        slug: ex_slug.clone(),
                        title: ex_doc.frontmatter.title.clone(),
                        href: ex_href.clone(),
                        status_code: glyph.quiet_code,
                        status_tone: glyph.tone,
                    });
            }
        }
    }

    // Build merged effective convention list for this thread (thread overrides shadow shared)
    let mut merged: BTreeMap<String, (&Convention, &'static str, Option<&Convention>)> =
        BTreeMap::new();
    for (k, cv) in &ws.conventions.symbols {
        merged.insert(k.clone(), (cv, "shared", None));
    }
    for (k, cv) in &td.conventions.symbols {
        let shadowed = ws.conventions.symbols.get(k);
        let scope = if shadowed.is_some() {
            "override"
        } else {
            "thread"
        };
        merged.insert(k.clone(), (cv, scope, shadowed));
    }

    let eff_map_for_rev: BTreeMap<String, &Convention> = merged
        .iter()
        .map(|(k, (cv, _, _))| (k.clone(), *cv))
        .collect();
    let mut rev_expanded_refs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (parent_k, parent_cv) in &eff_map_for_rev {
        if parent_cv.normalized_expanded_tex().is_none() {
            continue;
        }
        for dep_k in crate::conventions::resolve_expanded_transitive_keys(
            std::slice::from_ref(parent_k),
            &eff_map_for_rev,
            false,
        ) {
            rev_expanded_refs
                .entry(dep_k)
                .or_default()
                .push(parent_k.clone());
        }
    }
    let mut items: Vec<ConvItemPayload> = Vec::with_capacity(merged.len());
    for (key, (cv, scope, shadowed)) in merged {
        let mut cards = Vec::new();
        if scope == "shared" || scope == "override" {
            for (ot_slug, otd) in &ws.threads {
                for (cid, oc) in &otd.claims {
                    if oc.frontmatter.conventions.iter().any(|x| x == &key) {
                        cards.push(ConvCardRef {
                            thread: ot_slug.clone(),
                            id: cid.clone(),
                            kind: card_kind_code(oc.frontmatter.kind),
                            title: oc.frontmatter.title.clone(),
                            href: link_for(format!("/t/{ot_slug}/c/{cid}")),
                        });
                    }
                }
            }
        } else {
            for (cid, oc) in &td.claims {
                if oc.frontmatter.conventions.iter().any(|x| x == &key) {
                    cards.push(ConvCardRef {
                        thread: td.slug.clone(),
                        id: cid.clone(),
                        kind: card_kind_code(oc.frontmatter.kind),
                        title: oc.frontmatter.title.clone(),
                        href: link_for(format!("/t/{}/c/{cid}", td.slug)),
                    });
                }
            }
        }

        // Order current thread's cards first, then cross-thread alphabetically
        cards.sort_by(|a, b| {
            let a_local = a.thread != td.slug;
            let b_local = b.thread != td.slug;
            a_local
                .cmp(&b_local)
                .then_with(|| a.thread.cmp(&b.thread))
                .then_with(|| a.id.cmp(&b.id))
        });

        let excerpts = excerpts_by_key.remove(&key).unwrap_or_default();
        let src_tex = cv
            .source_notation
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let maybe_rewrite = |html: String| -> String {
            if is_static {
                crate::markdown::rewrite_html_links(&html, 3)
            } else {
                html
            }
        };
        let src_html = if src_tex.is_empty() {
            String::new()
        } else {
            maybe_rewrite(render_markdown_in_workspace(&src_tex, ws, &td.slug))
        };
        let anchor = if scope == "shared" {
            format!("shared-conv-{key}")
        } else {
            format!("conv-{key}")
        };

        let disp_sym = cv.display_symbol(&key);
        let eff_mac = cv.effective_tex_macro(&key);
        items.push(ConvItemPayload {
            key: key.clone(),
            scope,
            anchor,
            raw_symbol_tex: cv.symbol.clone(),
            symbol_tex: disp_sym,
            symbol_html: render_convention_entry_symbol_html(cv, &key),
            definition_tex: cv.definition.clone(),
            definition_html: maybe_rewrite(render_markdown_in_workspace(
                &cv.definition,
                ws,
                &td.slug,
            )),
            source_notation_tex: src_tex,
            source_notation_html: src_html,
            macro_cmd: eff_mac.as_ref().map(|(k, _)| k.clone()),
            macro_exp: eff_mac.as_ref().map(|(_, v)| v.clone()),
            tex: cv.tex.clone(),
            expanded_tex: cv.expanded_tex.clone(),
            typst: cv.typst.clone(),
            expanded_typst: cv.expanded_typst.clone(),
            origin: cv.origin.clone(),
            shadowed_shared: shadowed.map(|s| build_shadowed(&key, s, ws, &td.slug, is_static)),
            cards,
            excerpts,
            used_by_conventions: rev_expanded_refs.remove(&key).unwrap_or_default(),
        });
    }

    (items, active_sources.into_values().collect())
}

fn collect_spool_symbol_conflicts(
    eff_convs: &BTreeMap<String, (&Convention, bool, bool)>,
    mount: &str,
    item_ref: &str,
    item_href: &str,
    sc: &crate::spool::SpoolScope,
    seen: &mut std::collections::BTreeSet<(String, String)>,
    out: &mut Vec<LedgerConflictPayload>,
) {
    for sym in sc.symbols.values() {
        let Some((cv, is_shared, _)) = eff_convs.get(&sym.stem) else {
            continue;
        };
        let local_tex = cv
            .effective_tex_macro(&sym.stem)
            .map(|(_, e)| e)
            .unwrap_or_else(|| cv.tex.clone().unwrap_or_default());
        let local_tex_t = local_tex.trim();
        let spool_tex_t = sym.tex.trim();
        let local_def = cv.definition.trim();
        let spool_def = sym.definition.trim();
        let same_tex = local_tex_t == spool_tex_t;
        let same_def = local_def == spool_def || spool_def.is_empty();
        let local_exp = cv.normalized_expanded_tex().unwrap_or("");
        let spool_exp = sym.expanded_tex.trim();
        let same_exp = local_exp == spool_exp;
        let local_exp_typ = cv.expanded_typst.as_deref().map(str::trim).unwrap_or("");
        let spool_exp_typ = sym.expanded_typst.trim();
        let same_exp_typ = local_exp_typ == spool_exp_typ;
        if same_tex && same_def && same_exp && same_exp_typ {
            continue;
        }
        let expected_origin = format!("@{mount}/{}", sym.stem);
        let already_aliased = eff_convs
            .values()
            .any(|(c, _, _)| c.origin.as_deref() == Some(expected_origin.as_str()));
        if already_aliased || !seen.insert((mount.to_string(), sym.stem.clone())) {
            continue;
        }
        let left_anchor = if *is_shared {
            format!("shared-conv-{}", sym.stem)
        } else {
            format!("conv-{}", sym.stem)
        };
        let format_side = |tex: &str, def: &str, exp: &str, exp_typ: &str| -> String {
            if same_tex && same_def {
                if !same_exp {
                    return if exp.is_empty() {
                        "(no expanded_tex)".to_string()
                    } else {
                        format!("expanded_tex = {exp}")
                    };
                }
                return if exp_typ.is_empty() {
                    "(no expanded_typst)".to_string()
                } else {
                    format!("expanded_typst = {exp_typ}")
                };
            }
            if !tex.is_empty() && !def.is_empty() && same_tex {
                format!("{tex} ({def})")
            } else if !tex.is_empty() {
                tex.to_string()
            } else {
                def.to_string()
            }
        };
        let left_val = format_side(local_tex_t, local_def, local_exp, local_exp_typ);
        let right_val = format_side(spool_tex_t, spool_def, spool_exp, spool_exp_typ);
        out.push(LedgerConflictPayload {
            kind: "symbol",
            key: format!("\\{}", sym.stem),
            left_label: if *is_shared {
                "shared conventions".to_string()
            } else {
                "thread conventions".to_string()
            },
            left_value: left_val,
            left_anchor: Some(left_anchor),
            right_label: format!("@{mount}"),
            right_value: right_val,
            right_href: Some(item_href.to_string()),
            cited_refs: vec![LedgerConflictRef {
                label: item_ref.to_string(),
                href: item_href.to_string(),
            }],
            mount: Some(mount.to_string()),
            stem: Some(sym.stem.clone()),
            suggested_alias: Some(crate::identifiers::suggest_spool_symbol_alias(
                mount, &sym.stem,
            )),
        });
    }
}

fn ledger_scope_link(abs: &str, thread_slug: &str, is_static: bool) -> String {
    if is_static {
        let path_only = abs.split('?').next().unwrap_or(abs);
        if path_only == "/library/spools" || path_only.starts_with("/library/@") {
            "../../../library/index.html".to_string()
        } else {
            format!("../../../{}/index.html", path_only.trim_start_matches('/'))
        }
    } else {
        let sep = if abs.contains('?') { '&' } else { '?' };
        format!(
            "{abs}{sep}t={}",
            crate::web::types::percent_encode_query(thread_slug)
        )
    }
}

fn build_ambient_scope_payload(
    ws: &Workspace,
    td: &ThreadData,
    is_static: bool,
) -> AmbientScopePayload {
    let eff =
        crate::conventions::resolve_thread_ambient_scope(&ws.conventions, Some(&td.conventions));
    let render_md = |text: &str| -> String {
        let rendered = render_markdown_in_workspace(text, ws, &td.slug);
        if is_static {
            crate::markdown::rewrite_html_links(&rendered, 3)
        } else {
            rendered
        }
    };
    let eff_html = eff
        .standing_assumptions
        .as_deref()
        .map(render_md)
        .unwrap_or_default();
    let root_assumptions_raw = ws
        .conventions
        .standing_assumptions
        .clone()
        .unwrap_or_default();
    let root_assumptions_html = if root_assumptions_raw.trim().is_empty() {
        String::new()
    } else {
        render_md(root_assumptions_raw.trim())
    };

    let link_for = |abs: String| -> String { ledger_scope_link(&abs, &td.slug, is_static) };

    let eff_convs = ws.effective_conventions(&td.slug);
    let mut cited_scopes: Vec<(String, crate::conventions::EffectiveAmbientScope)> = Vec::new();
    let mut spool_scope_refs: BTreeMap<
        (String, String),
        (
            crate::conventions::EffectiveAmbientScope,
            Vec<LedgerConflictRef>,
        ),
    > = BTreeMap::new();
    let mut symbol_conflicts: Vec<LedgerConflictPayload> = Vec::new();
    let mut seen_sym_conflicts: std::collections::BTreeSet<(String, String)> =
        std::collections::BTreeSet::new();
    let mut href_by_label: BTreeMap<String, String> = BTreeMap::new();
    let mut refs_by_label: BTreeMap<String, Vec<LedgerConflictRef>> = BTreeMap::new();
    let mut seen_refs = std::collections::BTreeSet::new();
    let mut spool_readers: std::collections::HashMap<String, Option<crate::spool::SpoolReader>> =
        std::collections::HashMap::new();
    for doc in td.claims.values() {
        if doc.frontmatter.lifecycle != crate::model::Lifecycle::Active {
            continue;
        }
        for raw_ref in doc
            .frontmatter
            .deps
            .iter()
            .chain(doc.frontmatter.sources.iter())
        {
            if let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(raw_ref) {
                let dedup_key = format!("@{mount}/{item_id}");
                if !seen_refs.insert(dedup_key.clone()) {
                    continue;
                }
                let reader_opt = spool_readers.entry(mount.to_string()).or_insert_with(|| {
                    crate::spool::open_mounted_spool(&ws.spools, mount)
                        .ok()
                        .flatten()
                });
                if let Some(reader) = reader_opt
                    && let Ok(Some(item)) = reader.get_item_loose(item_id)
                    && let Ok(sc) = reader.get_scope(&item.scope_id)
                {
                    let item_href = link_for(format!("/library/@{mount}/{item_id}"));
                    if !sc.defaults.is_empty() {
                        let entry = spool_scope_refs
                            .entry((mount.to_string(), item.scope_id.clone()))
                            .or_insert_with(|| (sc.to_ambient_scope(), Vec::new()));
                        entry.1.push(LedgerConflictRef {
                            label: dedup_key.clone(),
                            href: item_href.clone(),
                        });
                    }
                    if !sc.symbols.is_empty() {
                        collect_spool_symbol_conflicts(
                            &eff_convs,
                            mount,
                            &dedup_key,
                            &item_href,
                            &sc,
                            &mut seen_sym_conflicts,
                            &mut symbol_conflicts,
                        );
                    }
                }
                continue;
            }
        }
        for raw_ref in &doc.frontmatter.sources {
            if crate::identifiers::parse_spool_ref(raw_ref).is_some() {
                continue;
            }
            let (sid, ex_opt) = crate::library::parse_source_ref(raw_ref);
            let dedup_key = match ex_opt {
                Some(ex) => format!("{sid}#{ex}"),
                None => sid.to_string(),
            };
            if !seen_refs.insert(dedup_key.clone()) {
                continue;
            }
            let src_opt = ws.library.index.sources.get(sid);
            if let Some(ex) = ex_opt {
                if let Some(ed) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex)) {
                    let sc =
                        crate::conventions::resolve_excerpt_ambient_scope(src_opt, &ed.frontmatter);
                    if !sc.defaults.is_empty() {
                        href_by_label.insert(
                            dedup_key.clone(),
                            link_for(format!("/library/{sid}/e/{ex}")),
                        );
                        cited_scopes.push((dedup_key, sc));
                    }
                }
            } else if let Some(src) = src_opt {
                let sc = crate::conventions::resolve_source_ambient_scope(src);
                if !sc.defaults.is_empty() {
                    href_by_label.insert(sid.to_string(), link_for(format!("/library/{sid}")));
                    cited_scopes.push((sid.to_string(), sc));
                }
            }
        }
    }
    for ((mount, scope_id), (amb, refs)) in spool_scope_refs {
        let lbl = if scope_id == "root" || scope_id.is_empty() {
            format!("@{mount}")
        } else {
            format!("@{mount} ({scope_id})")
        };
        href_by_label.insert(
            lbl.clone(),
            link_for(format!(
                "/library/spools?mount={}",
                crate::web::types::percent_encode_query(&mount)
            )),
        );
        refs_by_label.insert(lbl.clone(), refs);
        cited_scopes.push((lbl, amb));
    }

    let raw_conflicts = crate::conventions::detect_scope_default_conflicts(
        &format!("thread {}", td.slug),
        &eff,
        &cited_scopes,
    );
    let mut conflicts: Vec<LedgerConflictPayload> = raw_conflicts
        .into_iter()
        .map(|c| {
            let right_href = href_by_label.get(&c.right_scope).cloned();
            let cited_refs = refs_by_label
                .get(&c.right_scope)
                .cloned()
                .unwrap_or_default();
            LedgerConflictPayload {
                kind: "default",
                key: c.key,
                left_label: c.left_scope,
                left_value: c.left_value,
                left_anchor: None,
                right_label: c.right_scope,
                right_value: c.right_value,
                right_href,
                cited_refs,
                mount: None,
                stem: None,
                suggested_alias: None,
            }
        })
        .collect();
    conflicts.extend(symbol_conflicts);

    let count_thread = |t: &ThreadData| -> (usize, usize) {
        let mut active = 0usize;
        let mut locked = 0usize;
        for (cid, doc) in &t.claims {
            if doc.frontmatter.lifecycle == crate::model::Lifecycle::Active {
                active += 1;
                if t.evidence
                    .get(cid)
                    .is_some_and(|e| e.locked_interface_hash.is_some())
                {
                    locked += 1;
                }
            }
        }
        (active, locked)
    };
    let (thread_active_cards, thread_locked_cards) = count_thread(td);
    let mut root_active_cards = 0usize;
    let mut root_locked_cards = 0usize;
    for otd in ws.threads.values() {
        let (a, l) = count_thread(otd);
        root_active_cards += a;
        root_locked_cards += l;
    }

    AmbientScopePayload {
        root_assumptions: root_assumptions_raw,
        root_assumptions_html,
        thread_assumptions: td
            .conventions
            .standing_assumptions
            .clone()
            .unwrap_or_default(),
        replace_root: td.conventions.replace_root_assumptions,
        effective_assumptions_html: eff_html,
        root_defaults: ws.conventions.defaults.clone(),
        thread_defaults: td.conventions.defaults.clone(),
        effective_defaults: eff.defaults,
        thread_active_cards,
        thread_locked_cards,
        root_active_cards,
        root_locked_cards,
        conflicts,
        core_axes: crate::conventions::CORE_DEFAULT_AXES
            .iter()
            .map(|a| CoreDefaultAxisPayload {
                key: a.key,
                values: a.values,
                summary: a.summary,
            })
            .collect(),
    }
}

fn render_ambient_scope_box(ambient: &AmbientScopePayload, read_only: bool) -> String {
    let has_sa = !ambient.effective_assumptions_html.is_empty();
    let has_defs = !ambient.effective_defaults.is_empty();
    if !has_sa && !has_defs {
        return String::new();
    }
    let edit_btn = if read_only {
        String::new()
    } else {
        r#"<button type="button" class="btn ctrl-sm" id="conv-edit-setup-btn">Edit setup</button>"#
            .to_string()
    };
    let sa_html = if has_sa {
        format!(
            r#"<div class="conv-ambient-sa">{}</div>"#,
            ambient.effective_assumptions_html
        )
    } else {
        String::new()
    };
    let defs_html = if has_defs {
        let pairs: String = ambient
            .effective_defaults
            .iter()
            .map(|(k, v)| {
                format!(
                    r#"<span class="conv-def-pair"><code>{}</code> = <span>{}</span></span>"#,
                    escape_html(k),
                    escape_html(v)
                )
            })
            .collect();
        format!(r#"<div class="conv-ambient-defs">{pairs}</div>"#)
    } else {
        String::new()
    };
    format!(
        r#"<section class="conv-ambient-box" id="conv-ambient-box">
  <div class="conv-ambient-head">
    <h2 title="Assumptions and defaults that apply to every card in this thread or workspace, such as all rings are commutative with 1 or which Frobenius convention you use. Included in card hashes and shown to referees.">Standing setup</h2>
    {edit_btn}
  </div>
  {sa_html}
  {defs_html}
</section>"#
    )
}

fn render_initial_ledger_index(
    slug: &str,
    items: &[ConvItemPayload],
    ambient: &AmbientScopePayload,
    read_only: bool,
) -> String {
    let local_items: Vec<&ConvItemPayload> = items.iter().filter(|i| i.scope != "shared").collect();
    let shared_items: Vec<&ConvItemPayload> =
        items.iter().filter(|i| i.scope == "shared").collect();
    let first_selected_key = local_items
        .first()
        .or_else(|| shared_items.first())
        .map(|i| i.key.as_str());

    let ambient_html = render_ambient_scope_box(ambient, read_only);
    let add_setup_btn = if !read_only && ambient_html.is_empty() {
        r#"<button type="button" class="btn ctrl-sm" id="conv-add-setup-btn" title="Set assumptions and defaults that apply to every card in this thread or workspace. Included in card hashes and shown to referees.">+ Standing setup</button>"#
    } else {
        ""
    };

    let mut html = String::new();
    if items.is_empty() && ambient_html.is_empty() {
        let empty_cta = if read_only {
            String::new()
        } else {
            r#"<div class="conv-empty-actions"><button type="button" class="btn primary ctrl-sm" id="conv-empty-add">+ Add first convention</button><button type="button" class="btn ctrl-sm" id="conv-empty-setup" title="Set assumptions and defaults that apply to every card in this thread or workspace. Included in card hashes and shown to referees.">+ Standing setup</button></div>"#.to_string()
        };
        html.push_str(&format!(
            r#"<div class="conv-empty">
  <div class="conv-empty-title">No conventions defined yet</div>
  <p class="small muted">Shared notation lives in <code>conventions.toml</code> and thread-local overrides live in <code>threads/{slug}/conventions.toml</code>.</p>
  {empty_cta}
</div>"#
        ));
        return html;
    }

    html.push_str(&format!(
        r#"<div class="conv-index-head">
  <div>
    <h1>Index of notation</h1>
    <p class="small muted">Effective vocabulary for <code>{slug}</code>. Thread overrides supersede <code>conventions.toml</code>.</p>
  </div>
  {add_setup_btn}
</div>{ambient_html}"#
    ));
    if !local_items.is_empty() {
        let rows: String = local_items
            .iter()
            .map(|it| render_initial_row(it, Some(it.key.as_str()) == first_selected_key))
            .collect();
        html.push_str(&format!(
            r#"<section class="conv-group">
  <div class="conv-group-head">
    <h2>Thread-local &amp; overrides</h2>
    <span class="conv-group-path">threads/{slug}/conventions.toml</span>
  </div>
  <div class="conv-group-list">{rows}</div>
</section>"#
        ));
    }
    if !shared_items.is_empty() {
        let rows: String = shared_items
            .iter()
            .map(|it| render_initial_row(it, Some(it.key.as_str()) == first_selected_key))
            .collect();
        html.push_str(&format!(
            r#"<section class="conv-group">
  <div class="conv-group-head">
    <h2>Workspace shared</h2>
    <span class="conv-group-path">conventions.toml</span>
  </div>
  <div class="conv-group-list">{rows}</div>
</section>"#
        ));
    }
    html
}

fn render_legacy_thread_sources(
    td: &ThreadData,
    slug: &str,
    mode: super::shell::AccessMode,
) -> String {
    if td.sources.sources.is_empty() {
        return String::new();
    }
    let mut srows = String::new();
    for (sid, s) in &td.sources.sources {
        let bcls = if s.provenance.is_tainted() {
            "warning"
        } else {
            "muted"
        };
        let ref_html = if let Some(ref p) = s.path {
            if !mode.static_omits_library_pdfs()
                && std::path::Path::new(p)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
            {
                format!(
                    r#"{} &middot; <a href="/t/{slug}/pdf/{p}" target="_blank">Open PDF</a>"#,
                    escape_html(&s.ref_note),
                    p = escape_html(p)
                )
            } else {
                format!(
                    "{} (<code>{}</code>)",
                    escape_html(&s.ref_note),
                    escape_html(p)
                )
            }
        } else {
            escape_html(&s.ref_note)
        };
        srows.push_str(&format!(
            r#"<div class="conv-legacy-row">
  <div class="conv-legacy-main"><code>{sid}</code> <span>{cit}</span></div>
  <div class="conv-legacy-meta"><span class="badge {bcls}">{prov}</span><span class="small muted">{ref_html}</span></div>
</div>"#,
            sid = escape_html(sid),
            cit = escape_html(&s.citation),
            prov = s.provenance.label(),
        ));
    }
    let n = td.sources.sources.len();
    let lib_href = if mode.is_static_export() {
        "../../../library/index.html".to_string()
    } else {
        format!("/library?t={slug}")
    };
    format!(
        r#"<details class="conv-legacy-wrap">
  <summary class="conv-legacy-sum">
    <span>Legacy thread sources (<code>threads/{slug}/sources.toml</code> &middot; {n} {lbl})</span>
  </summary>
  <div class="conv-legacy-list">
    <div class="small muted" style="padding:4px 0 8px">Manage papers in <a href="{lib_href}">Library</a></div>
    {srows}
  </div>
</details>"#,
        lbl = if n == 1 { "entry" } else { "entries" },
    )
}

fn render_ledger_mutation_forms(slug: &str, csrf: &str) -> String {
    format!(
        r#"<div class="conv-panel" data-conv-panel="edit" hidden>
  <div id="conv-edit-banner" class="conv-warn-strip" hidden></div>
  <form method="post" action="/t/{slug}/conventions/save" id="conv-edit-form" class="form-stack conv-form" data-save-form="1" data-inline-save="1" data-dirty-scope="ledger">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="hidden" name="scope" id="conv-edit-scope" value="shared" />
    <input type="hidden" name="key" id="conv-edit-key" value="" />
    <input type="hidden" name="tex" id="conv-edit-tex" value="" />
    <input type="hidden" name="origin" id="conv-edit-origin" value="" />
    <div class="conv-form-head">
      <code id="conv-edit-key-label"></code>
      <span class="small muted" id="conv-edit-file-label"></span>
    </div>
    <div class="small muted" id="conv-edit-origin-row" hidden></div>
    <label>KaTeX macro (optional, bare TeX without $...$)
      <input type="text" name="katex_macro" id="conv-edit-macro" class="mono" placeholder="\cL=\mathcal{{L}}" />
    </label>
    <label>Expanded TeX (optional, bare TeX without $...$; requires KaTeX macro)
      <textarea name="expanded_tex" id="conv-edit-expanded-tex" class="mono conv-singleline-ta" rows="1" placeholder="\mathrm{{IndCoh}}_{{\mathrm{{Nilp}}}}(\mathrm{{LocSys}})"></textarea>
    </label>
    <div class="conv-form-row2">
      <label>Typst (optional)
        <input type="text" name="typst" id="conv-edit-typst" class="mono" placeholder="cal(L)" />
      </label>
      <label>Expanded Typst (optional; requires Typst)
        <input type="text" name="expanded_typst" id="conv-edit-expanded-typst" class="mono" placeholder="op(IndCoh)_(op(Nilp))" />
      </label>
    </div>
    <label>Definition (KaTeX supported; optional for macro shorthands)
      <textarea name="definition" id="conv-edit-def" rows="3"></textarea>
    </label>
    <label>Symbol override (optional, TeX with $...$)
      <textarea name="symbol" id="conv-edit-symbol" rows="2" placeholder="$G$"></textarea>
    </label>
    <label>Source notation (optional)
      <input type="text" name="source_notation" id="conv-edit-src" placeholder="e.g. $I - T_G$ in Bourgain-Gamburd 2008 §2" />
    </label>
    <div class="conv-live-preview">
      <div class="conv-live-label">Live preview</div>
      <div class="conv-live-body" id="conv-edit-preview"></div>
    </div>
    <div class="conv-form-foot">
      <div id="conv-edit-left-slot" class="small muted"></div>
      <div class="conv-form-btns">
        <button type="button" class="btn ctrl-sm" id="conv-edit-cancel">Cancel</button>
        <button type="submit" class="btn primary ctrl-sm" id="conv-edit-submit">Save</button>
      </div>
    </div>
  </form>
</div>
<div class="conv-panel" data-conv-panel="new" hidden>
  <form method="post" action="/t/{slug}/conventions/save" id="conv-new-form" class="form-stack conv-form" data-save-form="1" data-inline-save="1" data-dirty-scope="ledger">
    <input type="hidden" name="csrf" value="{csrf}" />
    <div class="conv-form-title">New convention</div>
    <div class="conv-form-row2">
      <label>Scope
        <select name="scope" id="conv-new-scope">
          <option value="shared">Shared (root)</option>
          <option value="thread">Thread ({slug})</option>
        </select>
      </label>
      <label>Key
        <input type="text" name="key" id="conv-new-key" placeholder="girth_bound" required />
      </label>
    </div>
    <label>KaTeX macro (optional, bare TeX without $...$)
      <input type="text" name="katex_macro" id="conv-new-macro" class="mono" placeholder="\cG=\mathcal{{G}}" />
    </label>
    <label>Expanded TeX (optional, bare TeX without $...$; requires KaTeX macro)
      <textarea name="expanded_tex" id="conv-new-expanded-tex" class="mono conv-singleline-ta" rows="1" placeholder="\mathrm{{IndCoh}}_{{\mathrm{{Nilp}}}}(\mathrm{{LocSys}})"></textarea>
    </label>
    <div class="conv-form-row2">
      <label>Typst (optional)
        <input type="text" name="typst" id="conv-new-typst" class="mono" placeholder="cal(G)" />
      </label>
      <label>Expanded Typst (optional; requires Typst)
        <input type="text" name="expanded_typst" id="conv-new-expanded-typst" class="mono" placeholder="op(IndCoh)_(op(Nilp))" />
      </label>
    </div>
    <label>Definition (KaTeX supported; optional for macro shorthands)
      <textarea name="definition" id="conv-new-def" rows="3" placeholder="Self-contained mathematical definition"></textarea>
    </label>
    <label>Symbol override (optional, TeX with $...$)
      <textarea name="symbol" id="conv-new-symbol" rows="2" placeholder="$g(G_p)$"></textarea>
    </label>
    <label>Source notation (optional)
      <input type="text" name="source_notation" id="conv-new-src" placeholder="e.g. girth(G) in Bourgain-Gamburd 2008 §2" />
    </label>
    <div class="conv-live-preview">
      <div class="conv-live-label">Live preview</div>
      <div class="conv-live-body" id="conv-new-preview"><span class="muted">Type symbol and definition...</span></div>
    </div>
    <div class="conv-form-foot">
      <span></span>
      <div class="conv-form-btns">
        <button type="button" class="btn ctrl-sm" id="conv-new-cancel">Cancel</button>
        <button type="submit" class="btn primary ctrl-sm">Save convention</button>
      </div>
    </div>
  </form>
</div>
<div class="conv-panel" data-conv-panel="setup" hidden>
  <form method="post" action="/t/{slug}/conventions/scope" id="conv-setup-form" class="form-stack conv-form" data-save-form="1" data-inline-save="1" data-dirty-scope="ledger">
    <input type="hidden" name="csrf" value="{csrf}" />
    <div class="conv-form-title" title="Assumptions and defaults that apply to every card in this thread or workspace. Included in card hashes and shown to referees.">Standing setup &amp; defaults</div>
    <p class="small muted">Applies to every card in scope, enters card hashes, and is shown to referees alongside cited sources.</p>
    <label>Scope
      <select name="scope" id="conv-setup-scope">
        <option value="thread">Thread ({slug})</option>
        <option value="shared">Shared (workspace root)</option>
      </select>
    </label>
    <div class="conv-setup-inherited" id="conv-setup-inherited" hidden></div>
    <label>Standing assumptions (KaTeX Markdown)
      <textarea name="standing_assumptions" id="conv-setup-sa" rows="3" placeholder="e.g. All rings are commutative with 1. Fix a prime p."></textarea>
    </label>
    <label class="conv-check-row" id="conv-setup-replace-wrap">
      <input type="checkbox" name="replace_root_assumptions" id="conv-setup-replace" value="1" />
      <span>Replace workspace-root assumptions instead of appending</span>
    </label>
    <div class="conv-def-picker-wrap">
      <div class="small muted">Add a standard default (or type custom <code>domain.key = value</code> below)</div>
      <div class="conv-def-picker" id="conv-def-picker">
        <select id="conv-def-axis" data-no-dirty="1" aria-label="Standard default key"></select>
        <select id="conv-def-val" data-no-dirty="1" aria-label="Standard default value"></select>
        <button type="button" class="btn ctrl-sm" id="conv-def-add">+ Set</button>
      </div>
      <div class="small muted" id="conv-def-summary"></div>
    </div>
    <label><span>Defaults (<code>key = value</code>, one per line)</span>
      <textarea name="defaults_text" id="conv-setup-defaults" rows="3" placeholder="ring = commutative_unital&#10;frobenius = geometric"></textarea>
    </label>
    <div class="small muted" id="conv-setup-impact"></div>
    <div class="conv-setup-foot">
      <div class="small muted mono conv-setup-file" id="conv-setup-file-label"></div>
      <div class="conv-form-btns">
        <button type="button" class="btn ctrl-sm" id="conv-setup-cancel">Cancel</button>
        <button type="submit" class="btn primary ctrl-sm">Save setup</button>
      </div>
    </div>
  </form>
</div>
<form method="post" action="/t/{slug}/conventions/delete" id="conv-delete-form" hidden>
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="scope" id="conv-del-scope" value="" />
  <input type="hidden" name="key" id="conv-del-key" value="" />
</form>
<form method="post" action="/t/{slug}/conventions/promote" id="conv-promote-form" hidden>
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="key" id="conv-promote-key" value="" />
</form>"#
    )
}

pub fn render_ledger_page(
    ws: &Workspace,
    td: &ThreadData,
    flash: Option<&str>,
    err_flash: Option<&str>,
    chrome: PageChrome<'_>,
) -> String {
    let mode = chrome.mode;
    let csrf_token = chrome.csrf_token;
    let slug = escape_html(&td.slug);
    let csrf = escape_html(csrf_token);
    let read_only = mode.is_read_only();
    let is_static = mode.is_static_export();

    let (items, sources) = build_ledger_items_and_sources(ws, td, is_static);
    let ambient = build_ambient_scope_payload(ws, td, is_static);
    let threads: Vec<String> = ws.threads.keys().cloned().collect();
    let override_count = items.iter().filter(|i| i.scope == "override").count();
    let conflict_count = {
        let defaults = ambient
            .conflicts
            .iter()
            .filter(|c| c.kind != "symbol")
            .count();
        let sym_keys: std::collections::BTreeSet<&str> = ambient
            .conflicts
            .iter()
            .filter(|c| c.kind == "symbol")
            .map(|c| c.key.as_str())
            .collect();
        defaults + sym_keys.len()
    };
    let flagged_count = items
        .iter()
        .filter(|i| {
            i.excerpts
                .iter()
                .any(|e| e.status_tone == "err" || e.status_tone == "warn")
        })
        .count();
    let macro_count = items.iter().filter(|i| i.macro_cmd.is_some()).count();

    let initial_index_html = render_initial_ledger_index(&slug, &items, &ambient, read_only);
    let legacy_sources_html = render_legacy_thread_sources(td, &slug, mode);

    let mut flash_html = String::new();
    if let Some(m) = flash.map(str::trim).filter(|s| !s.is_empty()) {
        flash_html.push_str(&format!(
            r#"<div class="conv-flash" id="conv-flash"><span>{}</span><button type="button" class="btn-ghost ctrl-sm" data-dismiss-parent="1" aria-label="Dismiss">&times;</button></div>"#,
            escape_html(m)
        ));
    }
    if let Some(e) = err_flash.map(str::trim).filter(|s| !s.is_empty()) {
        flash_html.push_str(&format!(
            r#"<div class="conv-flash err" id="conv-flash-err" role="alert"><span>{}</span><button type="button" class="btn-ghost ctrl-sm" data-dismiss-parent="1" aria-label="Dismiss">&times;</button></div>"#,
            escape_html(e)
        ));
    }

    let ov_btn = if override_count > 0 {
        format!(
            r#"<button type="button" class="btn btn-warn ctrl-sm" id="conv-attn-override" data-attn="override">{override_count} {}</button>"#,
            if override_count == 1 {
                "override"
            } else {
                "overrides"
            }
        )
    } else {
        String::new()
    };
    let conflict_btn = if conflict_count > 0 {
        format!(
            r#"<button type="button" class="btn btn-warn ctrl-sm" id="conv-attn-conflicts">{conflict_count} {}</button>"#,
            if conflict_count == 1 {
                "conflict"
            } else {
                "conflicts"
            }
        )
    } else {
        String::new()
    };
    let flagged_has_err = items
        .iter()
        .any(|i| i.excerpts.iter().any(|e| e.status_tone == "err"));
    let flag_btn = if flagged_count > 0 {
        let cls = if flagged_has_err {
            "btn btn-danger ctrl-sm"
        } else {
            "btn btn-warn ctrl-sm"
        };
        let fl_word = if flagged_count == 1 {
            "excerpt"
        } else {
            "excerpts"
        };
        format!(
            r#"<button type="button" class="{cls}" id="conv-attn-flagged" data-attn="flagged">{flagged_count} flagged {fl_word}</button>"#
        )
    } else {
        String::new()
    };
    let is_empty_page = items.is_empty()
        && ambient.effective_assumptions_html.is_empty()
        && ambient.effective_defaults.is_empty();
    let new_btn = if read_only {
        String::new()
    } else if is_empty_page {
        r#"<button type="button" class="btn ctrl-sm" id="conv-new-btn" title="Add convention (n)">+ New convention</button>"#.to_string()
    } else {
        r#"<button type="button" class="btn primary ctrl-sm" id="conv-new-btn" title="Add convention (n)">+ New convention</button>"#.to_string()
    };

    let group_seg = if items.is_empty() {
        String::new()
    } else {
        r#"<div class="seg conv-group-seg" id="conv-group-seg" role="group" aria-label="Group conventions">
          <button type="button" class="active" data-group="scope">By scope</button>
          <button type="button" data-group="source">By source</button>
        </div>"#
            .to_string()
    };

    let edit_tab_btn = if read_only {
        String::new()
    } else {
        r#"<button type="button" role="tab" class="rr-tab" data-conv-tab="edit" aria-selected="false" title="Edit selected convention (e)">Edit</button>"#.to_string()
    };
    let new_tab_btn = if read_only {
        String::new()
    } else {
        r#"<button type="button" role="tab" class="rr-tab" data-conv-tab="new" aria-selected="false" hidden>New</button><button type="button" role="tab" class="rr-tab" data-conv-tab="setup" aria-selected="false" title="Assumptions and defaults that apply to every card in this thread or workspace" hidden>Setup</button>"#.to_string()
    };
    let conflicts_tab_btn = if conflict_count > 0 {
        format!(
            r#"<button type="button" role="tab" class="rr-tab" data-conv-tab="conflicts" aria-selected="false">Conflicts<span class="rr-tab-count">{conflict_count}</span></button>"#
        )
    } else {
        String::new()
    };

    // Real server-rendered POST forms (omitted completely in read-only mode to honor zero-POST-form invariant)
    let mutation_forms_html = if read_only {
        String::new()
    } else {
        render_ledger_mutation_forms(&slug, &csrf)
    };

    let mut spool_map: BTreeMap<String, SourceSummary> = BTreeMap::new();
    for it in &items {
        if let Some(mount) = origin_mount_name(it.origin.as_deref()) {
            spool_map
                .entry(mount.to_string())
                .or_insert_with(|| SourceSummary {
                    id: mount.to_string(),
                    title: format!("@{mount}"),
                    href: if is_static {
                        "../../../library/index.html".to_string()
                    } else {
                        format!(
                            "/library/spools?mount={}&t={}",
                            crate::web::types::percent_encode_query(mount),
                            crate::web::types::percent_encode_query(&td.slug)
                        )
                    },
                });
        }
    }

    let payload = LedgerPayload {
        thread_slug: td.slug.clone(),
        read_only,
        threads,
        sources,
        spools: spool_map.into_values().collect(),
        ambient,
        items,
    };
    let payload_json = crate::web::types::json_for_script(&payload);

    let body_inner = format!(
        r##"<div class="shell-3col conv-shell" id="conv-shell">
  <main class="center-pane conv-center">
    <div class="conv-toolbar">
      <div class="conv-toolbar-left">
        <div class="conv-search-wrap">
          <input type="text" id="conv-search" class="ctrl-sm" placeholder="Search symbol, key, source, spool..." title="Focus search (/)" autocomplete="off" />
          <button type="button" id="conv-search-clear" class="conv-search-clear" hidden aria-label="Clear search">&times;</button>
        </div>
        <div class="conv-slice-wrap" id="conv-slice-wrap">
          <button type="button" class="btn ctrl-sm" id="conv-slice-btn" aria-haspopup="true" aria-expanded="false">
            <span id="conv-slice-label">Filter: All</span>
            <span class="conv-caret" aria-hidden="true">&#9662;</span>
          </button>
          <button type="button" class="btn btn-ghost ctrl-sm" id="conv-slice-reset" hidden title="Reset filter">&times;</button>
          <div class="conv-slice-menu" id="conv-slice-menu" hidden></div>
        </div>
        {group_seg}
      </div>
      <div class="conv-toolbar-right">
        {conflict_btn}
        {ov_btn}
        {flag_btn}
        {new_btn}
      </div>
    </div>
    {flash_html}
    <div class="conv-index-scroll" id="conv-index-scroll">
      <div class="conv-index-inner" id="conv-index-root">{initial_index_html}</div>
      <div class="conv-index-inner">{legacy_sources_html}</div>
    </div>
  </main>
  <div class="sash right-sash" data-sash="right" role="separator" aria-orientation="vertical" aria-label="Resize conventions inspector" title="Drag to resize · <120px to collapse · double-click to reset (])"><span class="sash-tip"></span></div>
  <aside class="right-rail conv-inspector" id="conv-inspector">
    <div class="rr-tabs" role="tablist" aria-label="Convention inspector">
      <button type="button" role="tab" class="rr-tab active" data-conv-tab="details" aria-selected="true">Details</button>
      {edit_tab_btn}
      <button type="button" role="tab" class="rr-tab" data-conv-tab="macros" aria-selected="false">Macros<span class="rr-tab-count" id="conv-macro-count">{macro_count}</span></button>
      {conflicts_tab_btn}
      {new_tab_btn}
    </div>
    <div class="rr-body conv-inspector-body">
      <div class="conv-panel" data-conv-panel="details" id="conv-details-panel"></div>
      {mutation_forms_html}
      <div class="conv-panel" data-conv-panel="macros" id="conv-macros-panel" hidden></div>
      <div class="conv-panel" data-conv-panel="conflicts" id="conv-conflicts-panel" hidden></div>
    </div>
  </aside>
</div>
<script type="application/json" id="conv-ledger-data">{payload_json}</script>
<script src="/assets/js/ledger.js" defer></script>"##,
    );

    page_shell(
        ws,
        td,
        "ledger",
        &format!("{} \u{00b7} Conventions", td.slug),
        chrome,
        &body_inner,
    )
}
