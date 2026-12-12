use super::shell::{PageChrome, card_kind_code, page_shell};
use crate::graph::excerpt_status_glyph;
use crate::markdown::{escape_html, render_markdown_in_workspace, render_markdown_with_math};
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
    symbol_tex: String,
    symbol_html: String,
    definition_tex: String,
    definition_html: String,
    source_notation_tex: String,
    source_notation_html: String,
    macro_cmd: Option<String>,
    macro_exp: Option<String>,
}

#[derive(Serialize)]
struct ConvItemPayload {
    key: String,
    /// `"shared"` | `"thread"` | `"override"`
    scope: &'static str,
    anchor: String,
    symbol_tex: String,
    symbol_html: String,
    definition_tex: String,
    definition_html: String,
    source_notation_tex: String,
    source_notation_html: String,
    macro_cmd: Option<String>,
    macro_exp: Option<String>,
    shadowed_shared: Option<ConvShadowedShared>,
    cards: Vec<ConvCardRef>,
    excerpts: Vec<ConvExcerptRef>,
}

#[derive(Serialize)]
struct SourceSummary {
    id: String,
    title: String,
    href: String,
}

#[derive(Serialize)]
struct LedgerPayload {
    thread_slug: String,
    read_only: bool,
    threads: Vec<String>,
    sources: Vec<SourceSummary>,
    items: Vec<ConvItemPayload>,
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
    cv: &Convention,
    ws: &Workspace,
    thread_slug: &str,
    is_static: bool,
) -> ConvShadowedShared {
    let maybe_rewrite = |html: String| -> String {
        if is_static {
            crate::export::rewrite_html_links(&html, 3)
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
    ConvShadowedShared {
        symbol_tex: cv.symbol.clone(),
        symbol_html: render_markdown_with_math(&cv.symbol),
        definition_tex: cv.definition.clone(),
        definition_html: maybe_rewrite(render_markdown_in_workspace(
            &cv.definition,
            ws,
            thread_slug,
        )),
        source_notation_tex: src_tex,
        source_notation_html: src_html,
        macro_cmd: cv.katex_macro.as_ref().map(|(k, _)| k.clone()),
        macro_exp: cv.katex_macro.as_ref().map(|(_, v)| v.clone()),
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

    let total = it.cards.len() + it.excerpts.len();
    let usage_label = if total == 0 {
        "unused".to_string()
    } else if it.excerpts.is_empty() {
        format!(
            "{} {}",
            it.cards.len(),
            if it.cards.len() == 1 { "card" } else { "cards" }
        )
    } else if it.cards.is_empty() {
        format!("{} SRC", it.excerpts.len())
    } else {
        format!(
            "{} {} · {} SRC",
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

    format!(
        r#"<div id="{anchor_esc}" class="{cls}" data-conv-key="{k_esc}" role="button" tabindex="0">
  <div class="conv-entry-gutter">
    <div class="conv-entry-sym">{sym}</div>
    <div class="conv-entry-meta">
      <span class="conv-entry-key">{k_esc}</span>{macro_html}{scope_cue}
    </div>
  </div>
  <div class="conv-entry-body">
    <div class="conv-entry-top">
      <div class="conv-entry-def">{def}</div>
      <div class="{usage_cls}">{flag_html}<span>{usage_label}</span></div>
    </div>
    {src_line}
  </div>
</div>"#,
        sym = it.symbol_html,
        def = it.definition_html,
    )
}

#[expect(
    clippy::too_many_lines,
    reason = "legacy view monolith; shrinks once inline JS moves to assets/js in P2-21"
)]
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
    let link_for = |abs: String| -> String {
        if is_static {
            format!("../../../{}/index.html", abs.trim_start_matches('/'))
        } else if abs.starts_with("/library") {
            format!(
                "{abs}?t={}",
                crate::web::state::percent_encode_query(&td.slug)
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
                crate::export::rewrite_html_links(&html, 3)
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

        items.push(ConvItemPayload {
            key,
            scope,
            anchor,
            symbol_tex: cv.symbol.clone(),
            symbol_html: render_markdown_with_math(&cv.symbol),
            definition_tex: cv.definition.clone(),
            definition_html: maybe_rewrite(render_markdown_in_workspace(
                &cv.definition,
                ws,
                &td.slug,
            )),
            source_notation_tex: src_tex,
            source_notation_html: src_html,
            macro_cmd: cv.katex_macro.as_ref().map(|(k, _)| k.clone()),
            macro_exp: cv.katex_macro.as_ref().map(|(_, v)| v.clone()),
            shadowed_shared: shadowed.map(|s| build_shadowed(s, ws, &td.slug, is_static)),
            cards,
            excerpts,
        });
    }

    let threads: Vec<String> = ws.threads.keys().cloned().collect();
    let sources: Vec<SourceSummary> = active_sources.into_values().collect();
    let override_count = items.iter().filter(|i| i.scope == "override").count();
    let flagged_count = items
        .iter()
        .filter(|i| {
            i.excerpts
                .iter()
                .any(|e| e.status_tone == "err" || e.status_tone == "warn")
        })
        .count();
    let macro_count = items.iter().filter(|i| i.macro_cmd.is_some()).count();

    // Order initial SSR list: thread-local & overrides first, then workspace shared
    let local_items: Vec<&ConvItemPayload> = items.iter().filter(|i| i.scope != "shared").collect();
    let shared_items: Vec<&ConvItemPayload> =
        items.iter().filter(|i| i.scope == "shared").collect();
    let first_selected_key = local_items
        .first()
        .or_else(|| shared_items.first())
        .map(|i| i.key.as_str());

    let mut initial_index_html = String::new();
    if items.is_empty() {
        let empty_cta = if read_only {
            String::new()
        } else {
            r#"<div style="margin-top:12px"><button type="button" class="btn primary ctrl-sm" id="conv-empty-add">+ Add first convention</button></div>"#.to_string()
        };
        initial_index_html.push_str(&format!(
            r#"<div class="conv-empty">
  <div class="conv-empty-title">No conventions defined yet</div>
  <p class="small muted">Shared notation lives in <code>conventions.toml</code> and thread-local overrides live in <code>threads/{slug}/conventions.toml</code>.</p>
  {empty_cta}
</div>"#
        ));
    } else {
        initial_index_html.push_str(&format!(
            r#"<div class="conv-index-head">
  <div>
    <h1>Index of notation</h1>
    <p class="small muted">Effective vocabulary for <code>{slug}</code>. Thread overrides supersede <code>conventions.toml</code>.</p>
  </div>
</div>"#
        ));
        if !local_items.is_empty() {
            let rows: String = local_items
                .iter()
                .map(|it| render_initial_row(it, Some(it.key.as_str()) == first_selected_key))
                .collect();
            initial_index_html.push_str(&format!(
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
            initial_index_html.push_str(&format!(
                r#"<section class="conv-group">
  <div class="conv-group-head">
    <h2>Workspace shared</h2>
    <span class="conv-group-path">conventions.toml</span>
  </div>
  <div class="conv-group-list">{rows}</div>
</section>"#
            ));
        }
    }

    // Legacy thread-local `sources.toml`: hidden completely when empty
    let legacy_sources_html = if td.sources.sources.is_empty() {
        String::new()
    } else {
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
        let lib_href = if is_static {
            "../../../library/index.html".to_string()
        } else {
            format!("/library?t={slug}")
        };
        format!(
            r#"<details class="conv-legacy-wrap">
  <summary class="conv-legacy-sum">
    <span>Legacy thread sources (<code>threads/{slug}/sources.toml</code> &middot; {n} {lbl})</span>
    <span class="small muted">Manage papers in <a href="{lib_href}">Library</a></span>
  </summary>
  <div class="conv-legacy-list">{srows}</div>
</details>"#,
            lbl = if n == 1 { "entry" } else { "entries" },
        )
    };

    let mut flash_html = String::new();
    if let Some(m) = flash.map(str::trim).filter(|s| !s.is_empty()) {
        flash_html.push_str(&format!(
            r#"<div class="conv-flash" id="conv-flash"><span>{}</span><button type="button" class="btn-ghost ctrl-sm" onclick="this.parentElement.remove()" aria-label="Dismiss">&times;</button></div>"#,
            escape_html(m)
        ));
    }
    if let Some(e) = err_flash.map(str::trim).filter(|s| !s.is_empty()) {
        flash_html.push_str(&format!(
            r#"<div class="conv-flash err" id="conv-flash-err" role="alert"><span>{}</span><button type="button" class="btn-ghost ctrl-sm" onclick="this.parentElement.remove()" aria-label="Dismiss">&times;</button></div>"#,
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
    let flagged_has_err = items
        .iter()
        .any(|i| i.excerpts.iter().any(|e| e.status_tone == "err"));
    let flag_btn = if flagged_count > 0 {
        let cls = if flagged_has_err {
            "btn btn-danger ctrl-sm"
        } else {
            "btn btn-warn ctrl-sm"
        };
        format!(
            r#"<button type="button" class="{cls}" id="conv-attn-flagged" data-attn="flagged">{flagged_count} flagged SRC</button>"#
        )
    } else {
        String::new()
    };
    let new_btn = if read_only {
        String::new()
    } else {
        r#"<button type="button" class="btn primary ctrl-sm" id="conv-new-btn" title="Add convention (n)">+ New convention</button>"#.to_string()
    };

    let group_seg = if items.is_empty() {
        String::new()
    } else {
        r#"<div class="seg conv-group-seg" id="conv-group-seg" role="group" aria-label="Group conventions">
          <button type="button" class="active" data-group="scope">By scope</button>
          <button type="button" data-group="source">By paper</button>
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
        r#"<button type="button" role="tab" class="rr-tab" data-conv-tab="new" aria-selected="false" hidden>New</button>"#.to_string()
    };

    // Real server-rendered POST forms (omitted completely in read-only mode to honor zero-POST-form invariant)
    let mutation_forms_html = if read_only {
        String::new()
    } else {
        format!(
            r#"<div class="conv-panel" data-conv-panel="edit" hidden>
  <div id="conv-edit-banner" class="conv-warn-strip" hidden></div>
  <form method="post" action="/t/{slug}/conventions/save" id="conv-edit-form" class="form-stack conv-form" data-save-form="1">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="hidden" name="scope" id="conv-edit-scope" value="shared" />
    <input type="hidden" name="key" id="conv-edit-key" value="" />
    <div class="conv-form-head">
      <code id="conv-edit-key-label"></code>
      <span class="small muted" id="conv-edit-file-label"></span>
    </div>
    <label>Symbol (TeX)
      <input type="text" name="symbol" id="conv-edit-symbol" placeholder="$G$" required />
    </label>
    <label>Definition (KaTeX supported)
      <textarea name="definition" id="conv-edit-def" rows="3" required></textarea>
    </label>
    <label>Source notation (optional)
      <input type="text" name="source_notation" id="conv-edit-src" placeholder="e.g. $I - T_G$ in Bourgain-Gamburd 2008 §2" />
    </label>
    <label>KaTeX macro (optional)
      <input type="text" name="katex_macro" id="conv-edit-macro" placeholder="\cL=\mathcal{{L}}" />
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
  <form method="post" action="/t/{slug}/conventions/save" id="conv-new-form" class="form-stack conv-form" data-save-form="1">
    <input type="hidden" name="csrf" value="{csrf}" />
    <div class="conv-form-title">New convention</div>
    <div class="conv-form-row2">
      <label>Scope
        <select name="scope" id="conv-new-scope">
          <option value="shared">Shared (root)</option>
          <option value="thread">Thread ({slug})</option>
        </select>
      </label>
      <label>Key slug
        <input type="text" name="key" id="conv-new-key" placeholder="girth_bound" required />
      </label>
    </div>
    <label>Symbol (TeX)
      <input type="text" name="symbol" id="conv-new-symbol" placeholder="$g(G_p)$" required />
    </label>
    <label>Definition (KaTeX supported)
      <textarea name="definition" id="conv-new-def" rows="3" placeholder="Self-contained mathematical definition" required></textarea>
    </label>
    <label>Source notation (optional)
      <input type="text" name="source_notation" id="conv-new-src" placeholder="e.g. girth(G) in Bourgain-Gamburd 2008 §2" />
    </label>
    <label>KaTeX macro (optional)
      <input type="text" name="katex_macro" id="conv-new-macro" placeholder="\cG=\mathcal{{G}}" />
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
    };

    let payload = LedgerPayload {
        thread_slug: td.slug.clone(),
        read_only,
        threads,
        sources,
        items,
    };
    let payload_json = crate::web::state::json_for_script(&payload);

    let body_inner = format!(
        r##"<div class="shell-3col conv-shell" id="conv-shell">
  <section class="center-pane conv-center">
    <div class="conv-toolbar">
      <div class="conv-toolbar-left">
        <div class="conv-search-wrap">
          <input type="text" id="conv-search" class="ctrl-sm" placeholder="Search symbol, key, paper..." title="Focus search (/)" autocomplete="off" />
          <button type="button" id="conv-search-clear" class="conv-search-clear" hidden aria-label="Clear search">&times;</button>
        </div>
        <div class="conv-slice-wrap" id="conv-slice-wrap">
          <button type="button" class="btn ctrl-sm" id="conv-slice-btn" aria-haspopup="true" aria-expanded="false">
            <span id="conv-slice-label">Slice: All effective</span>
            <span class="conv-caret" aria-hidden="true">&#9662;</span>
          </button>
          <button type="button" class="btn btn-ghost ctrl-sm" id="conv-slice-reset" hidden title="Reset slice">&times;</button>
          <div class="conv-slice-menu" id="conv-slice-menu" hidden></div>
        </div>
        {group_seg}
      </div>
      <div class="conv-toolbar-right">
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
  </section>
  <div class="sash right-sash" data-sash="right" role="separator" aria-orientation="vertical" aria-label="Resize conventions inspector" title="Drag to resize · <120px to collapse · double-click to reset (])"><span class="sash-tip"></span></div>
  <aside class="right-rail conv-inspector" id="conv-inspector">
    <div class="rr-tabs" role="tablist" aria-label="Convention inspector">
      <button type="button" role="tab" class="rr-tab active" data-conv-tab="details" aria-selected="true">Details</button>
      {edit_tab_btn}
      <button type="button" role="tab" class="rr-tab" data-conv-tab="macros" aria-selected="false">Macros<span class="rr-tab-count" id="conv-macro-count">{macro_count}</span></button>
      {new_tab_btn}
    </div>
    <div class="rr-body conv-inspector-body">
      <div class="conv-panel" data-conv-panel="details" id="conv-details-panel"></div>
      {mutation_forms_html}
      <div class="conv-panel" data-conv-panel="macros" id="conv-macros-panel" hidden></div>
    </div>
  </aside>
</div>
<script type="application/json" id="conv-ledger-data">{payload_json}</script>
<script>
(function () {{
  var rawEl = document.getElementById("conv-ledger-data");
  if (!rawEl) return;
  var DATA;
  try {{ DATA = JSON.parse(rawEl.textContent || "{{}}"); }} catch (_) {{ return; }}
  var items = DATA.items || [];
  var threadSlug = DATA.thread_slug || "";
  var readOnly = !!DATA.read_only;

  var state = {{
    selectedKey: null,
    query: "",
    facet: {{ kind: "all", value: null }},
    groupBy: "scope",
    tab: items.length === 0 && !readOnly ? "new" : "details",
    editTarget: "effective",
    sliceOpen: false,
    armedAction: null,
    formula: ""
  }};

  function esc(s) {{
    return String(s == null ? "" : s)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }}

  function totalUses(it) {{ return (it.cards ? it.cards.length : 0) + (it.excerpts ? it.excerpts.length : 0); }}
  function hasFlagged(it) {{
    return (it.excerpts || []).some(function (e) {{ return e.status_tone === "err" || e.status_tone === "warn"; }});
  }}
  function findItem(key) {{
    for (var i = 0; i < items.length; i++) if (items[i].key === key) return items[i];
    return null;
  }}
  function curItem() {{ return findItem(state.selectedKey) || items[0] || null; }}

  function parseHashKey() {{
    var h = (location.hash || "").replace(/^#/, "");
    if (!h) return null;
    try {{
      if (h.indexOf("shared-conv-") === 0) return decodeURIComponent(h.slice(12));
      if (h.indexOf("conv-") === 0) return decodeURIComponent(h.slice(5));
    }} catch (_) {{
      return null;
    }}
    return null;
  }}

  function orderedDefaults() {{
    var loc = items.filter(function (i) {{ return i.scope !== "shared"; }});
    var sh = items.filter(function (i) {{ return i.scope === "shared"; }});
    return loc.concat(sh);
  }}

  function initSelection() {{
    var hk = parseHashKey();
    if (hk && findItem(hk)) {{
      state.selectedKey = hk;
      state.tab = "details";
      return;
    }}
    var ord = orderedDefaults();
    state.selectedKey = ord.length ? ord[0].key : null;
  }}

  function filteredItems() {{
    var q = state.query.trim().toLowerCase();
    var f = state.facet;
    return items.filter(function (it) {{
      if (f.kind === "scope") {{
        if (f.value === "shared" && it.scope !== "shared") return false;
        if (f.value === "thread" && it.scope === "shared") return false;
      }} else if (f.kind === "source") {{
        if (f.value === "__freeform__") {{
          if (!it.source_notation_tex || (it.excerpts && it.excerpts.length > 0)) return false;
        }} else {{
          var matched = (it.excerpts || []).some(function (e) {{ return e.source_id === f.value; }});
          if (!matched) return false;
        }}
      }} else if (f.kind === "thread") {{
        var inThread = (it.cards || []).some(function (c) {{ return c.thread === f.value; }});
        if (!inThread) return false;
      }} else if (f.kind === "hygiene") {{
        if (f.value === "override" && it.scope !== "override") return false;
        if (f.value === "unused" && totalUses(it) > 0) return false;
        if (f.value === "macros" && !it.macro_cmd) return false;
        if (f.value === "flagged" && !hasFlagged(it)) return false;
      }}
      if (!q) return true;
      var parts = [
        it.key, it.symbol_tex, it.definition_tex, it.source_notation_tex || "",
        it.macro_cmd || "", it.macro_exp || ""
      ];
      (it.excerpts || []).forEach(function (e) {{ parts.push(e.source_id, e.source_title, e.title); }});
      (it.cards || []).forEach(function (c) {{ parts.push(c.thread, c.id, c.title); }});
      return parts.join(" ").toLowerCase().indexOf(q) !== -1;
    }});
  }}

  function visibleKeys() {{
    var list = filteredItems();
    if (state.facet.kind === "all" && state.groupBy === "scope") {{
      return list.filter(function (x) {{ return x.scope !== "shared"; }})
        .concat(list.filter(function (x) {{ return x.scope === "shared"; }}))
        .map(function (x) {{ return x.key; }});
    }}
    return list.map(function (x) {{ return x.key; }});
  }}

  function renderMath(el, extraMacros) {{
    if (!el || typeof window.renderAutocrankMath !== "function") return;
    window.renderAutocrankMath(el, extraMacros);
  }}

  function sliceLabel() {{
    var f = state.facet;
    if (f.kind === "all") return "Slice: All effective";
    if (f.kind === "scope") return f.value === "shared" ? "Scope: Shared" : "Scope: Thread-local";
    if (f.kind === "source") {{
      if (f.value === "__freeform__") return "Source: Unlinked notes";
      var found = (DATA.sources || []).find(function (s) {{ return s.id === f.value; }});
      return "Paper: " + (found ? found.title : f.value);
    }}
    if (f.kind === "thread") return "Thread: " + f.value;
    var map = {{ override: "Overrides", unused: "Unused", macros: "KaTeX macros", flagged: "Flagged SRC" }};
    return "Hygiene: " + (map[f.value] || f.value);
  }}

  function renderSliceMenu() {{
    var menu = document.getElementById("conv-slice-menu");
    if (!menu) return;
    var f = state.facet;
    var srcs = (DATA.sources || []).map(function (s) {{
      var n = items.filter(function (it) {{
        return (it.excerpts || []).some(function (e) {{ return e.source_id === s.id; }});
      }}).length;
      return {{ id: s.id, title: s.title, count: n }};
    }});
    var freeformN = items.filter(function (it) {{
      return it.source_notation_tex && !(it.excerpts && it.excerpts.length);
    }}).length;
    var threads = (DATA.threads || []).map(function (t) {{
      var n = items.filter(function (it) {{
        return (it.cards || []).some(function (c) {{ return c.thread === t; }});
      }}).length;
      return {{ slug: t, count: n }};
    }});
    var shN = items.filter(function (x) {{ return x.scope === "shared"; }}).length;
    var thN = items.filter(function (x) {{ return x.scope !== "shared"; }}).length;
    var ovN = items.filter(function (x) {{ return x.scope === "override"; }}).length;
    var unN = items.filter(function (x) {{ return totalUses(x) === 0; }}).length;
    var mcN = items.filter(function (x) {{ return !!x.macro_cmd; }}).length;
    var flN = items.filter(hasFlagged).length;

    function row(kind, val, labelHtml, count, tone) {{
      var act = f.kind === kind && f.value === val ? " is-active" : "";
      var valAttr = val === null ? "" : esc(val);
      var cntCls = tone ? (" " + tone) : "";
      return '<button type="button" class="conv-facet-row' + act + '" data-fkind="' + kind + '" data-fval="' + valAttr + '">' +
        '<span class="conv-facet-lbl">' + labelHtml + '</span>' +
        '<span class="conv-facet-cnt' + cntCls + '">' + count + '</span></button>';
    }}

    var html = '<div class="conv-facet-group"><div class="conv-facet-head">Scope</div>' +
      row("all", null, "All effective", items.length, "") +
      row("scope", "shared", "Shared (conventions.toml)", shN, "") +
      row("scope", "thread", "Thread-local (" + esc(threadSlug) + ")", thN, "") +
      '</div>';

    if (srcs.length || freeformN) {{
      html += '<div class="conv-facet-group"><div class="conv-facet-head">By paper (Rosetta)</div>';
      srcs.forEach(function (s) {{ html += row("source", s.id, esc(s.title), s.count, ""); }});
      if (freeformN) html += row("source", "__freeform__", "Other cited papers (unlinked)", freeformN, "");
      html += '</div>';
    }}

    if (threads.length) {{
      html += '<div class="conv-facet-group"><div class="conv-facet-head">Used in thread</div>';
      threads.forEach(function (t) {{ html += row("thread", t.slug, '<code>' + esc(t.slug) + '</code>', t.count, ""); }});
      html += '</div>';
    }}

    html += '<div class="conv-facet-group"><div class="conv-facet-head">Hygiene &amp; macros</div>' +
      row("hygiene", "override", "Overrides", ovN, ovN ? "warn" : "") +
      row("hygiene", "unused", "Unused", unN, "") +
      row("hygiene", "macros", "KaTeX macros", mcN, mcN ? "link" : "") +
      row("hygiene", "flagged", "OCR / suspect SRC", flN, flN ? "err" : "") +
      '</div>';

    menu.innerHTML = html;
    menu.querySelectorAll(".conv-facet-row").forEach(function (b) {{
      b.addEventListener("click", function () {{
        var k = b.getAttribute("data-fkind");
        var v = b.getAttribute("data-fval");
        setFacet(k, k === "all" ? null : v);
      }});
    }});
  }}

  function renderEntryRow(it, rosettaPromoted, emittedIds) {{
    var cur = curItem();
    var isSel = cur && it.key === cur.key && state.tab !== "new";
    var cls = "conv-entry" + (isSel ? " is-selected" : "") + (it.scope === "override" ? " is-override" : "");
    var macroHtml = it.macro_cmd ? '<span class="conv-entry-macro">' + esc(it.macro_cmd) + '</span>' : "";
    var scopeCue = it.scope === "override"
      ? '<span class="conv-entry-ovr">override</span>'
      : it.scope === "thread"
        ? '<span class="conv-entry-local">local</span>'
        : "";

    var flagCode = "", flagTone = "";
    (it.excerpts || []).forEach(function (e) {{
      if (e.status_tone === "err" && flagTone !== "err") {{ flagCode = e.status_code; flagTone = "err"; }}
      else if (e.status_tone === "warn" && !flagCode) {{ flagCode = e.status_code; flagTone = "warn"; }}
    }});
    var flagHtml = flagCode ? '<span class="conv-flag ' + flagTone + '">' + esc(flagCode) + '</span>' : "";

    var uses = totalUses(it);
    var usageTxt;
    if (state.facet.kind === "thread") {{
      var tn = (it.cards || []).filter(function (c) {{ return c.thread === state.facet.value; }}).length;
      usageTxt = tn + " in " + state.facet.value;
    }} else if (uses === 0) {{
      usageTxt = "unused";
    }} else if (!it.excerpts || !it.excerpts.length) {{
      usageTxt = it.cards.length + (it.cards.length === 1 ? " card" : " cards");
    }} else if (!it.cards || !it.cards.length) {{
      usageTxt = it.excerpts.length + " SRC";
    }} else {{
      usageTxt = it.cards.length + (it.cards.length === 1 ? " card" : " cards") + " · " + it.excerpts.length + " SRC";
    }}
    var usageHtml = '<div class="conv-entry-usage' + (uses === 0 ? " is-unused" : "") + '">' + flagHtml + '<span>' + esc(usageTxt) + '</span></div>';

    var bodyHtml;
    if (rosettaPromoted && it.source_notation_html) {{
      bodyHtml =
        '<div class="conv-entry-top">' +
          '<div class="conv-rosetta-line is-promoted">' + it.source_notation_html + '</div>' +
          usageHtml +
        '</div>' +
        '<div class="conv-entry-def is-secondary">' + it.definition_html + '</div>';
    }} else {{
      bodyHtml =
        '<div class="conv-entry-top">' +
          '<div class="conv-entry-def">' + it.definition_html + '</div>' +
          usageHtml +
        '</div>' +
        (it.source_notation_html ? '<div class="conv-rosetta-line">' + it.source_notation_html + '</div>' : "");
    }}

    var idAttr = "";
    if (!emittedIds || !emittedIds[it.anchor]) {{
      if (emittedIds) emittedIds[it.anchor] = true;
      idAttr = ' id="' + esc(it.anchor) + '"';
    }}

    return '<div' + idAttr + ' class="' + cls + '" data-conv-key="' + esc(it.key) + '" role="button" tabindex="0">' +
      '<div class="conv-entry-gutter">' +
        '<div class="conv-entry-sym">' + it.symbol_html + '</div>' +
        '<div class="conv-entry-meta"><span class="conv-entry-key">' + esc(it.key) + '</span>' + macroHtml + scopeCue + '</div>' +
      '</div>' +
      '<div class="conv-entry-body">' + bodyHtml + '</div>' +
    '</div>';
  }}

  function renderIndex() {{
    var root = document.getElementById("conv-index-root");
    if (!root) return;
    if (!items.length) {{
      root.innerHTML = '<div class="conv-empty">' +
        '<div class="conv-empty-title">No conventions defined yet</div>' +
        '<p class="small muted">Shared notation lives in <code>conventions.toml</code> and thread-local overrides live in <code>threads/' + esc(threadSlug) + '/conventions.toml</code>.</p>' +
        (readOnly ? "" : '<div style="margin-top:12px"><button type="button" class="btn primary ctrl-sm" id="conv-empty-add">+ Add first convention</button></div>') +
        '</div>';
      var emptyBtn = document.getElementById("conv-empty-add");
      if (emptyBtn) emptyBtn.addEventListener("click", openNew);
      return;
    }}

    var list = filteredItems();
    var singlePaper = state.facet.kind === "source";
    var byPaper = singlePaper || state.groupBy === "source";
    var emittedIds = Object.create(null);
    var html = "";

    if (singlePaper) {{
      var src = (DATA.sources || []).find(function (s) {{ return s.id === state.facet.value; }});
      var title = src ? src.title : "Other cited papers (unlinked)";
      var sub = src
        ? "Conventions linked via library/excerpts/" + src.id + "/"
        : "Conventions carrying source_notation text without a linked Library excerpt.";
      html += '<div class="conv-index-head"><div><h1>' + esc(title) + '</h1><p class="small muted">' + esc(sub) + '</p></div>' +
        (src ? "<a class='btn btn-nav ctrl-sm' href='" + esc(src.href) + "'>Open in Library &rarr;</a>" : "") + '</div>';
      if (list.length) {{
        html += '<div class="conv-group-list">' + list.map(function (it) {{ return renderEntryRow(it, true, emittedIds); }}).join("") + '</div>';
      }} else {{
        html += '<div class="conv-empty-slice">No conventions match the current filter.</div>';
      }}
    }} else if (byPaper) {{
      html += '<div class="conv-index-head"><div><h1>Conventions by paper</h1><p class="small muted">Grouped by linked Library sources with source notation promoted above definitions.</p></div></div>';
      var seen = {{}};
      var secs = [];
      (DATA.sources || []).forEach(function (src) {{
        var rows = list.filter(function (it) {{
          return (it.excerpts || []).some(function (e) {{ return e.source_id === src.id; }});
        }});
        if (rows.length) {{
          rows.forEach(function (r) {{ seen[r.key] = true; }});
          secs.push({{ title: src.title, sub: rows.length + " linked via SRC", href: src.href, rows: rows }});
        }}
      }});
      var freeform = list.filter(function (it) {{ return !seen[it.key] && it.source_notation_html; }});
      if (freeform.length) secs.push({{ title: "Other cited papers (unlinked)", sub: freeform.length + " entries", href: null, rows: freeform }});
      var nativeOnly = list.filter(function (it) {{ return !seen[it.key] && !it.source_notation_html; }});
      if (nativeOnly.length) secs.push({{ title: "Workspace-native", sub: nativeOnly.length + " entries", href: null, rows: nativeOnly }});

      if (!secs.length) {{
        html += '<div class="conv-empty-slice">No conventions match the current filter.</div>';
      }} else {{
        secs.forEach(function (sec) {{
          html += '<section class="conv-group">' +
            '<div class="conv-group-head"><h2>' + esc(sec.title) + '</h2>' +
            '<div class="conv-group-right"><span class="conv-group-path">' + esc(sec.sub) + '</span>' +
            (sec.href ? "<a class='conv-group-link' href='" + esc(sec.href) + "'>Library &rarr;</a>" : "") + '</div></div>' +
            '<div class="conv-group-list">' + sec.rows.map(function (it) {{ return renderEntryRow(it, true, emittedIds); }}).join("") + '</div>' +
            '</section>';
        }});
      }}
    }} else {{
      var hTitle = "Index of notation";
      var hSub = 'Effective vocabulary for <code>' + esc(threadSlug) + '</code>. Thread overrides supersede <code>conventions.toml</code>.';
      if (state.facet.kind === "scope") {{
        hTitle = state.facet.value === "shared" ? "Workspace shared" : "Thread-local (" + threadSlug + ")";
        hSub = state.facet.value === "shared" ? "<code>conventions.toml</code>" : "<code>threads/" + esc(threadSlug) + "/conventions.toml</code>";
      }} else if (state.facet.kind === "thread") {{
        hTitle = "Used in " + state.facet.value;
        hSub = list.length + " conventions referenced by cards in <code>" + esc(state.facet.value) + "</code>.";
      }} else if (state.facet.kind === "hygiene") {{
        var m = {{
          override: ["Shadowed overrides", "Superseding <code>conventions.toml</code> in <code>" + esc(threadSlug) + "</code>."],
          unused: ["Unused conventions", "Not referenced by any card or Library excerpt."],
          macros: ["Conventions with KaTeX macros", "Active custom commands loaded across cards and manuscripts."],
          flagged: ["Linked to OCR / suspect SRC", "Review upstream excerpt status in Library."]
        }}[state.facet.value] || ["Filtered conventions", ""];
        hTitle = m[0];
        hSub = m[1];
      }}

      html += '<div class="conv-index-head"><div><h1>' + esc(hTitle) + '</h1><p class="small muted">' + hSub + '</p></div></div>';
      if (!list.length) {{
        html += '<div class="conv-empty-slice">No conventions match the current filter.</div>';
      }} else if (state.facet.kind === "all") {{
        var loc = list.filter(function (x) {{ return x.scope !== "shared"; }});
        var sh = list.filter(function (x) {{ return x.scope === "shared"; }});
        if (loc.length) {{
          html += '<section class="conv-group"><div class="conv-group-head"><h2>Thread-local &amp; overrides</h2><span class="conv-group-path">threads/' + esc(threadSlug) + '/conventions.toml</span></div>' +
            '<div class="conv-group-list">' + loc.map(function (it) {{ return renderEntryRow(it, false, emittedIds); }}).join("") + '</div></section>';
        }}
        if (sh.length) {{
          html += '<section class="conv-group"><div class="conv-group-head"><h2>Workspace shared</h2><span class="conv-group-path">conventions.toml</span></div>' +
            '<div class="conv-group-list">' + sh.map(function (it) {{ return renderEntryRow(it, false, emittedIds); }}).join("") + '</div></section>';
        }}
      }} else {{
        html += '<div class="conv-group-list">' + list.map(function (it) {{ return renderEntryRow(it, false, emittedIds); }}).join("") + '</div>';
      }}
    }}

    root.innerHTML = html;
    renderMath(root);
    root.querySelectorAll(".conv-entry[data-conv-key]").forEach(function (el) {{
      el.addEventListener("click", function () {{
        selectConv(el.getAttribute("data-conv-key"), true);
      }});
      el.addEventListener("keydown", function (ev) {{
        if (ev.key === "Enter" || ev.key === " ") {{
          ev.preventDefault();
          selectConv(el.getAttribute("data-conv-key"), true);
        }}
      }});
    }});
  }}

  function renderDetails() {{
    var panel = document.getElementById("conv-details-panel");
    if (!panel) return;
    var cur = curItem();
    if (!cur) {{
      panel.innerHTML = '<div class="conv-empty-slice">Select a convention to inspect details and references.</div>';
      return;
    }}

    var scopeText = cur.scope === "shared"
      ? "conventions.toml"
      : cur.scope === "override"
        ? "overrides shared"
        : "threads/" + threadSlug + "/conventions.toml";

    var shadowHtml = "";
    if (cur.scope === "override" && cur.shadowed_shared) {{
      var revArmed = state.armedAction === "revert:" + cur.key;
      shadowHtml = '<div class="conv-warn-strip">' +
        '<div class="conv-warn-title">Shadows shared conventions.toml</div>' +
        '<div class="conv-warn-body">' + cur.shadowed_shared.definition_html + '</div>' +
        (readOnly ? "" :
          '<div class="conv-warn-actions">' +
            '<button type="button" class="btn ctrl-sm" id="conv-edit-shared-btn">Edit shared</button>' +
            '<button type="button" class="btn btn-warn ctrl-sm" id="conv-revert-btn">' + (revArmed ? "Confirm revert" : "Revert to shared") + '</button>' +
          '</div>') +
        '</div>';
    }}

    var srcHtml = cur.source_notation_html
      ? '<div class="conv-det-sec"><div class="conv-det-label">Source notation</div><div class="conv-det-src">' + cur.source_notation_html + '</div></div>'
      : "";

    var actionBtns =
      '<button type="button" class="btn ctrl-sm" id="conv-copy-tex">Copy TeX</button>' +
      '<button type="button" class="btn ctrl-sm" id="conv-copy-key">Copy key</button>';
    if (cur.macro_cmd) {{
      actionBtns += '<button type="button" class="btn ctrl-sm conv-mono" id="conv-copy-macro">' + esc(cur.macro_cmd) + '</button>';
    }}
    if (!readOnly && cur.scope === "shared") {{
      actionBtns += '<button type="button" class="btn ctrl-sm" id="conv-override-btn">Override locally</button>';
    }} else if (!readOnly && cur.scope === "thread") {{
      actionBtns += '<button type="button" class="btn ctrl-sm" id="conv-promote-btn">Promote to shared</button>';
    }}

    var localCards = (cur.cards || []).filter(function (c) {{ return c.thread === threadSlug; }});
    var crossCards = (cur.cards || []).filter(function (c) {{ return c.thread !== threadSlug; }});
    var excerpts = cur.excerpts || [];

    function cardLink(c, showThread) {{
      return "<a class='conv-ref-row' href='" + esc(c.href) + "'>" +
        '<span class="conv-ref-top"><span class="conv-ref-kind">' + esc(c.kind) + (showThread ? " · " + esc(c.thread) : "") + '</span><span class="conv-ref-slug">' + esc(c.id) + '</span></span>' +
        '<span class="conv-ref-title">' + esc(c.title) + '</span></a>';
    }}
    function exLink(e) {{
      var code = e.status_code
        ? '<span class="conv-flag ' + esc(e.status_tone) + '">' + esc(e.status_code) + '</span>'
        : '<span class="conv-ref-kind">SRC</span>';
      return "<a class='conv-ref-row' href='" + esc(e.href) + "'>" +
        '<span class="conv-ref-top"><span class="conv-ref-kind">' + esc(e.source_id) + '</span>' + code + '</span>' +
        '<span class="conv-ref-title">' + esc(e.title) + '</span></a>';
    }}

    var impactHtml = "";
    if (totalUses(cur) === 0) {{
      var delArmed = state.armedAction === "delete:" + cur.key;
      impactHtml = '<div class="conv-unused-row"><span class="small muted">Unused across workspace.</span>' +
        (readOnly ? "" : '<button type="button" class="btn btn-danger ctrl-sm' + (delArmed ? " is-on" : "") + '" id="conv-del-btn">' + (delArmed ? "Confirm delete" : "Delete") + '</button>') +
        '</div>';
    }} else {{
      if (localCards.length) {{
        impactHtml += '<div class="conv-ref-group"><div class="conv-det-label">' + esc(threadSlug) + ' cards (' + localCards.length + ')</div>' +
          localCards.map(function (c) {{ return cardLink(c, false); }}).join("") + '</div>';
      }}
      if (crossCards.length) {{
        impactHtml += '<div class="conv-ref-group"><div class="conv-det-label">Other threads (' + crossCards.length + ')</div>' +
          crossCards.map(function (c) {{ return cardLink(c, true); }}).join("") + '</div>';
      }}
      if (excerpts.length) {{
        impactHtml += '<div class="conv-ref-group"><div class="conv-det-label">Library SRC excerpts (' + excerpts.length + ')</div>' +
          excerpts.map(exLink).join("") + '</div>';
      }}
    }}

    panel.innerHTML =
      '<div class="conv-det-head">' +
        '<div class="conv-det-sym">' + cur.symbol_html + '</div>' +
        '<div class="conv-det-meta"><code>' + esc(cur.key) + '</code> &middot; <span>' + esc(scopeText) + '</span></div>' +
      '</div>' +
      '<div class="conv-det-def">' + cur.definition_html + '</div>' +
      shadowHtml + srcHtml +
      '<div class="conv-det-actions">' + actionBtns + '</div>' +
      '<div class="conv-det-sec conv-det-impact">' + impactHtml + '</div>';

    renderMath(panel);

    var cpTex = document.getElementById("conv-copy-tex");
    if (cpTex) cpTex.addEventListener("click", function () {{ copyAutocrankRef(cpTex, cur.symbol_tex); }});
    var cpKey = document.getElementById("conv-copy-key");
    if (cpKey) cpKey.addEventListener("click", function () {{ copyAutocrankRef(cpKey, 'conventions = ["' + cur.key + '"]'); }});
    var cpMac = document.getElementById("conv-copy-macro");
    if (cpMac && cur.macro_cmd) cpMac.addEventListener("click", function () {{ copyAutocrankRef(cpMac, cur.macro_cmd); }});

    var ovBtn = document.getElementById("conv-override-btn");
    if (ovBtn) ovBtn.addEventListener("click", function () {{ openEdit("new_override"); }});
    var esBtn = document.getElementById("conv-edit-shared-btn");
    if (esBtn) esBtn.addEventListener("click", function () {{ openEdit("shadowed_shared"); }});
    var prBtn = document.getElementById("conv-promote-btn");
    if (prBtn) prBtn.addEventListener("click", function () {{
      var f = document.getElementById("conv-promote-form");
      var k = document.getElementById("conv-promote-key");
      if (f && k) {{ k.value = cur.key; window.AUTOCRANK_DIRTY = false; f.submit(); }}
    }});
    var revBtn = document.getElementById("conv-revert-btn");
    if (revBtn) revBtn.addEventListener("click", function () {{
      var tok = "revert:" + cur.key;
      if (state.armedAction !== tok) {{ state.armedAction = tok; renderDetails(); return; }}
      submitDelete("thread", cur.key);
    }});
    var delBtn = document.getElementById("conv-del-btn");
    if (delBtn) delBtn.addEventListener("click", function () {{
      var tok = "delete:" + cur.key;
      if (state.armedAction !== tok) {{ state.armedAction = tok; renderDetails(); return; }}
      submitDelete(cur.scope === "shared" ? "shared" : "thread", cur.key);
    }});
  }}

  function submitDelete(scope, key) {{
    var f = document.getElementById("conv-delete-form");
    var sc = document.getElementById("conv-del-scope");
    var k = document.getElementById("conv-del-key");
    if (f && sc && k) {{ sc.value = scope; k.value = key; window.AUTOCRANK_DIRTY = false; f.submit(); }}
  }}

  function parseMacroInput(raw) {{
    var s = (raw || "").trim();
    var eq = s.indexOf("=");
    if (eq <= 0 || eq >= s.length - 1) return null;
    var k = s.slice(0, eq).trim();
    var v = s.slice(eq + 1).trim();
    if (!k || !v) return null;
    var out = {{}};
    out[k] = v;
    return out;
  }}

  function updateFormPreview(symEl, defEl, macEl, outEl) {{
    if (!outEl) return;
    var sym = (symEl && symEl.value || "").trim();
    var def = (defEl && defEl.value || "").trim();
    if (!sym && !def) {{
      outEl.innerHTML = '<span class="muted">Type symbol and definition...</span>';
      return;
    }}
    outEl.innerHTML = '<span class="conv-live-sym">' + esc(sym) + '</span> ' + esc(def);
    renderMath(outEl, parseMacroInput(macEl && macEl.value));
  }}

  function populateEditForm() {{
    if (readOnly) return;
    var cur = curItem();
    if (!cur) return;
    var isNewOvr = state.editTarget === "new_override";
    var isSh = state.editTarget === "shadowed_shared" && cur.shadowed_shared;
    var src = isSh ? cur.shadowed_shared : cur;
    var targetScope = isNewOvr ? "thread" : (isSh || cur.scope === "shared" ? "shared" : "thread");
    var fileLbl = targetScope === "shared" ? "conventions.toml" : "threads/" + threadSlug + "/conventions.toml";

    var banner = document.getElementById("conv-edit-banner");
    if (banner) {{
      if (isNewOvr) {{
        banner.hidden = false;
        banner.innerHTML = '<div class="conv-warn-title">Creating thread override in ' + esc(threadSlug) + '</div><div class="conv-warn-body">Saves to <code>threads/' + esc(threadSlug) + '/conventions.toml</code> and shadows shared definition.</div>';
      }} else if (isSh) {{
        banner.hidden = false;
        banner.innerHTML = '<div class="conv-warn-title">Editing shared conventions.toml</div><div class="conv-warn-body">Currently shadowed by thread override in <code>' + esc(threadSlug) + '</code>.</div>';
      }} else {{
        banner.hidden = true;
        banner.innerHTML = "";
      }}
    }}

    document.getElementById("conv-edit-scope").value = targetScope;
    document.getElementById("conv-edit-key").value = cur.key;
    document.getElementById("conv-edit-key-label").textContent = cur.key;
    document.getElementById("conv-edit-file-label").textContent = fileLbl;
    var symEl = document.getElementById("conv-edit-symbol");
    var defEl = document.getElementById("conv-edit-def");
    var srcEl = document.getElementById("conv-edit-src");
    var macEl = document.getElementById("conv-edit-macro");
    symEl.value = src.symbol_tex || "";
    defEl.value = src.definition_tex || "";
    srcEl.value = src.source_notation_tex || "";
    macEl.value = (src.macro_cmd && src.macro_exp) ? (src.macro_cmd + "=" + src.macro_exp) : "";

    var subBtn = document.getElementById("conv-edit-submit");
    if (subBtn) subBtn.textContent = isNewOvr ? "Save override" : "Save";

    var leftSlot = document.getElementById("conv-edit-left-slot");
    if (leftSlot) {{
      if (!isNewOvr && !isSh && totalUses(cur) === 0) {{
        var delArmed = state.armedAction === "delete:" + cur.key;
        leftSlot.innerHTML = '<button type="button" class="btn btn-danger ctrl-sm' + (delArmed ? " is-on" : "") + '" id="conv-edit-del-btn">' + (delArmed ? "Confirm delete" : "Delete") + '</button>';
        var dbtn = document.getElementById("conv-edit-del-btn");
        if (dbtn) dbtn.addEventListener("click", function () {{
          var tok = "delete:" + cur.key;
          if (state.armedAction !== tok) {{
            state.armedAction = tok;
            dbtn.classList.add("is-on");
            dbtn.textContent = "Confirm delete";
            return;
          }}
          submitDelete(cur.scope === "shared" ? "shared" : "thread", cur.key);
        }});
      }} else if (totalUses(cur) > 0) {{
        leftSlot.textContent = totalUses(cur) + " active refs";
      }} else {{
        leftSlot.textContent = "";
      }}
    }}

    updateFormPreview(symEl, defEl, macEl, document.getElementById("conv-edit-preview"));
  }}

  function renderMacrosPanel() {{
    var panel = document.getElementById("conv-macros-panel");
    if (!panel) return;
    var withMac = items.filter(function (x) {{ return x.macro_cmd && x.macro_exp; }});
    var preamble = withMac.map(function (x) {{
      return "\\newcommand{{" + x.macro_cmd + "}}{{" + x.macro_exp + "}} % " + x.key;
    }}).join("\n");

    if (!state.formula && withMac.length) {{
      state.formula = "$" + withMac.map(function (x) {{ return x.macro_cmd; }}).join(",\\; ") + "$";
    }}

    var listHtml = withMac.length
      ? '<div class="conv-macro-list">' + withMac.map(function (it) {{
          return '<button type="button" class="conv-macro-row" data-jump-key="' + esc(it.key) + '">' +
            '<span class="conv-macro-left"><span class="conv-macro-sym">' + it.symbol_html + '</span><code>' + esc(it.macro_cmd) + ' &rarr; ' + esc(it.macro_exp) + '</code></span>' +
            '<span class="conv-macro-key">' + esc(it.key) + '</span></button>';
        }}).join("") + '</div>'
      : '<div class="small muted">No KaTeX macros defined yet.</div>';

    panel.innerHTML =
      '<div class="conv-det-sec" style="border-top:0;padding-top:0">' +
        '<div class="conv-macro-head"><span class="conv-det-label" style="margin:0">Workspace KaTeX macros (' + withMac.length + ')</span>' +
        (withMac.length ? '<button type="button" class="btn ctrl-sm" id="conv-copy-preamble">Copy preamble</button>' : "") + '</div>' +
        listHtml +
        (preamble ? '<pre class="conv-preamble">' + esc(preamble) + '</pre>' : "") +
      '</div>' +
      '<div class="conv-det-sec">' +
        '<div class="conv-det-label">Live macro sandbox</div>' +
        '<textarea id="conv-sandbox-in" class="conv-sandbox-in" rows="2" placeholder="Try $...$ using active macros">' + esc(state.formula) + '</textarea>' +
        '<div id="conv-sandbox-out" class="conv-live-preview conv-sandbox-out"></div>' +
      '</div>';

    renderMath(panel);
    var cp = document.getElementById("conv-copy-preamble");
    if (cp) cp.addEventListener("click", function () {{ copyAutocrankRef(cp, preamble); }});
    panel.querySelectorAll(".conv-macro-row[data-jump-key]").forEach(function (b) {{
      b.addEventListener("click", function () {{
        selectConv(b.getAttribute("data-jump-key"), true);
        setTab("details");
      }});
    }});
    var sin = document.getElementById("conv-sandbox-in");
    var sout = document.getElementById("conv-sandbox-out");
    function drawSandbox() {{
      if (!sout) return;
      var v = (sin && sin.value || "").trim();
      state.formula = v;
      if (!v) {{ sout.innerHTML = '<span class="muted small">Rendered formula appears here</span>'; return; }}
      sout.textContent = v;
      renderMath(sout);
    }}
    drawSandbox();
    if (sin) sin.addEventListener("input", drawSandbox);
  }}

  function syncToolbar() {{
    var lbl = document.getElementById("conv-slice-label");
    var btn = document.getElementById("conv-slice-btn");
    var rst = document.getElementById("conv-slice-reset");
    var seg = document.getElementById("conv-group-seg");
    var sclear = document.getElementById("conv-search-clear");
    if (lbl) lbl.textContent = sliceLabel();
    if (btn) btn.classList.toggle("is-filtered", state.facet.kind !== "all");
    if (rst) rst.hidden = state.facet.kind === "all";
    if (sclear) sclear.hidden = !state.query;
    if (seg) {{
      seg.hidden = state.facet.kind === "source" || items.length === 0;
      seg.querySelectorAll("button[data-group]").forEach(function (b) {{
        b.classList.toggle("active", b.getAttribute("data-group") === state.groupBy);
      }});
    }}
    var ovAttn = document.getElementById("conv-attn-override");
    if (ovAttn) ovAttn.hidden = state.facet.kind !== "all";
    var flAttn = document.getElementById("conv-attn-flagged");
    if (flAttn) flAttn.hidden = state.facet.kind !== "all";
  }}

  function syncTabs() {{
    document.querySelectorAll(".rr-tab[data-conv-tab]").forEach(function (b) {{
      var t = b.getAttribute("data-conv-tab");
      if (t === "new") b.hidden = state.tab !== "new";
      if (t === "edit") b.hidden = readOnly || !curItem();
      var act = t === state.tab;
      b.classList.toggle("active", act);
      b.setAttribute("aria-selected", act ? "true" : "false");
    }});
    document.querySelectorAll(".conv-panel[data-conv-panel]").forEach(function (p) {{
      p.hidden = p.getAttribute("data-conv-panel") !== state.tab;
    }});
    if (state.tab === "details") renderDetails();
    else if (state.tab === "edit") populateEditForm();
    else if (state.tab === "macros") renderMacrosPanel();
  }}

  function confirmDiscardConvEdits(msg) {{
    if (!window.AUTOCRANK_DIRTY) return true;
    if (state.tab !== "edit" && state.tab !== "new") return true;
    if (!window.confirm(msg)) return false;
    window.AUTOCRANK_DIRTY = false;
    return true;
  }}

  function setTab(tab) {{
    if ((tab === "edit" || tab === "new") && readOnly) return;
    if (tab === state.tab) return;
    if (!confirmDiscardConvEdits("You have unsaved convention edits. Discard them and switch tabs?")) return;
    if (tab !== "edit" && tab !== "new") window.AUTOCRANK_DIRTY = false;
    state.tab = tab;
    state.armedAction = null;
    if (tab !== "edit") state.editTarget = "effective";
    var shell = document.getElementById("conv-shell");
    if (shell && shell.hasAttribute("data-hide-right") && typeof applyRailState === "function") {{
      applyRailState("right", false, true);
    }}
    syncTabs();
    renderIndex();
  }}

  function selectConv(key, pushHash) {{
    if (!findItem(key)) return;
    if (key === state.selectedKey && state.tab !== "new") return;
    if (!confirmDiscardConvEdits("You have unsaved convention edits. Discard them and switch conventions?")) return;
    state.selectedKey = key;
    state.armedAction = null;
    state.editTarget = "effective";
    if (state.tab === "new") state.tab = "details";
    var cur = curItem();
    if (pushHash && cur && history && history.replaceState) {{
      try {{ history.replaceState(null, "", "#" + cur.anchor); }} catch (_) {{}}
    }}
    var shell = document.getElementById("conv-shell");
    if (shell && shell.hasAttribute("data-hide-right") && typeof applyRailState === "function") {{
      applyRailState("right", false, true);
    }}
    renderIndex();
    syncTabs();
  }}

  function openEdit(target) {{
    if (readOnly || !curItem()) return;
    var nextTarget = target || "effective";
    if ((state.tab === "edit" && state.editTarget !== nextTarget) || state.tab === "new") {{
      if (!confirmDiscardConvEdits("You have unsaved convention edits. Discard them and open editor?")) return;
    }}
    state.editTarget = nextTarget;
    state.tab = "edit";
    state.armedAction = null;
    var shell = document.getElementById("conv-shell");
    if (shell && shell.hasAttribute("data-hide-right") && typeof applyRailState === "function") {{
      applyRailState("right", false, true);
    }}
    syncTabs();
    var sym = document.getElementById("conv-edit-symbol");
    if (sym) sym.focus();
  }}

  function openNew() {{
    if (readOnly) return;
    if (state.tab === "edit" && !confirmDiscardConvEdits("You have unsaved convention edits. Discard them and create a new convention?")) return;
    state.tab = "new";
    state.armedAction = null;
    var shell = document.getElementById("conv-shell");
    if (shell && shell.hasAttribute("data-hide-right") && typeof applyRailState === "function") {{
      applyRailState("right", false, true);
    }}
    syncTabs();
    renderIndex();
    var k = document.getElementById("conv-new-key");
    if (k) k.focus();
  }}

  function setFacet(kind, val) {{
    state.facet = {{ kind: kind, value: val }};
    closeSliceMenu();
    syncToolbar();
    renderIndex();
  }}

  function closeSliceMenu() {{
    state.sliceOpen = false;
    var menu = document.getElementById("conv-slice-menu");
    var btn = document.getElementById("conv-slice-btn");
    if (menu) menu.hidden = true;
    if (btn) btn.setAttribute("aria-expanded", "false");
  }}

  // Wire static controls
  var searchEl = document.getElementById("conv-search");
  if (searchEl) {{
    searchEl.addEventListener("input", function () {{
      state.query = searchEl.value;
      syncToolbar();
      renderIndex();
    }});
  }}
  var searchClear = document.getElementById("conv-search-clear");
  if (searchClear) {{
    searchClear.addEventListener("click", function () {{
      state.query = "";
      if (searchEl) {{ searchEl.value = ""; searchEl.focus(); }}
      syncToolbar();
      renderIndex();
    }});
  }}
  var sliceBtn = document.getElementById("conv-slice-btn");
  if (sliceBtn) {{
    sliceBtn.addEventListener("click", function (ev) {{
      ev.stopPropagation();
      state.sliceOpen = !state.sliceOpen;
      var menu = document.getElementById("conv-slice-menu");
      if (state.sliceOpen) renderSliceMenu();
      if (menu) menu.hidden = !state.sliceOpen;
      sliceBtn.setAttribute("aria-expanded", state.sliceOpen ? "true" : "false");
    }});
  }}
  var sliceReset = document.getElementById("conv-slice-reset");
  if (sliceReset) sliceReset.addEventListener("click", function () {{ setFacet("all", null); }});

  var groupSeg = document.getElementById("conv-group-seg");
  if (groupSeg) {{
    groupSeg.querySelectorAll("button[data-group]").forEach(function (b) {{
      b.addEventListener("click", function () {{
        state.groupBy = b.getAttribute("data-group");
        syncToolbar();
        renderIndex();
      }});
    }});
  }}
  var ovAttn = document.getElementById("conv-attn-override");
  if (ovAttn) ovAttn.addEventListener("click", function () {{ setFacet("hygiene", "override"); }});
  var flAttn = document.getElementById("conv-attn-flagged");
  if (flAttn) flAttn.addEventListener("click", function () {{ setFacet("hygiene", "flagged"); }});
  var newBtn = document.getElementById("conv-new-btn");
  if (newBtn) newBtn.addEventListener("click", openNew);

  document.querySelectorAll(".rr-tab[data-conv-tab]").forEach(function (b) {{
    b.addEventListener("click", function () {{ setTab(b.getAttribute("data-conv-tab")); }});
  }});

  // Guard SSE auto-reload whenever editing any input/textarea in Edit or New forms
  ["conv-edit-form", "conv-new-form"].forEach(function (fid) {{
    var f = document.getElementById(fid);
    if (!f) return;
    f.addEventListener("input", function () {{ window.AUTOCRANK_DIRTY = true; }});
    f.addEventListener("submit", function () {{ window.AUTOCRANK_DIRTY = false; }});
  }});

  var editCancel = document.getElementById("conv-edit-cancel");
  if (editCancel) editCancel.addEventListener("click", function () {{ setTab("details"); }});
  var newCancel = document.getElementById("conv-new-cancel");
  if (newCancel) newCancel.addEventListener("click", function () {{ setTab("details"); }});

  // Debounced live KaTeX previews
  var pvTimer = null;
  function bindLivePreview(prefix) {{
    var s = document.getElementById(prefix + "-symbol");
    var d = document.getElementById(prefix + "-def");
    var m = document.getElementById(prefix + "-macro");
    var o = document.getElementById(prefix + "-preview");
    if (!s || !d || !o) return;
    function schedule() {{
      clearTimeout(pvTimer);
      pvTimer = setTimeout(function () {{ updateFormPreview(s, d, m, o); }}, 100);
    }}
    s.addEventListener("input", schedule);
    d.addEventListener("input", schedule);
    if (m) m.addEventListener("input", schedule);
  }}
  bindLivePreview("conv-edit");
  bindLivePreview("conv-new");

  // Click-away closes slice popover
  window.addEventListener("click", function (ev) {{
    var wrap = document.getElementById("conv-slice-wrap");
    if (state.sliceOpen && wrap && !wrap.contains(ev.target)) closeSliceMenu();
  }});

  // Keyboard loop: / search, j/k or Up/Down navigate, e edit, n new, Esc exit
  document.addEventListener("keydown", function (ev) {{
    var t = ev.target;
    var tag = t && t.tagName ? t.tagName.toUpperCase() : "";
    var typing = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || (t && t.isContentEditable);

    if (ev.key === "Escape") {{
      if (state.sliceOpen) {{ closeSliceMenu(); return; }}
      if (typing) {{ t.blur(); return; }}
      if (state.tab === "edit" || state.tab === "new") {{ setTab("details"); return; }}
      return;
    }}
    if (typing || ev.ctrlKey || ev.metaKey || ev.altKey) return;

    if (ev.key === "/") {{
      ev.preventDefault();
      if (searchEl) searchEl.focus();
    }} else if (ev.key === "j" || ev.key === "ArrowDown") {{
      var keys = visibleKeys();
      if (!keys.length) return;
      ev.preventDefault();
      var idx = keys.indexOf(state.selectedKey);
      var next = keys[Math.min(keys.length - 1, idx + 1)];
      selectConv(next, true);
      var el = document.querySelector('.conv-entry[data-conv-key="' + CSS.escape(next) + '"]');
      if (el) el.scrollIntoView({{ block: "nearest" }});
    }} else if (ev.key === "k" || ev.key === "ArrowUp") {{
      var keysUp = visibleKeys();
      if (!keysUp.length) return;
      ev.preventDefault();
      var idxUp = keysUp.indexOf(state.selectedKey);
      var prev = keysUp[Math.max(0, idxUp - 1)];
      selectConv(prev, true);
      var elUp = document.querySelector('.conv-entry[data-conv-key="' + CSS.escape(prev) + '"]');
      if (elUp) elUp.scrollIntoView({{ block: "nearest" }});
    }} else if (ev.key === "e" && !readOnly && curItem()) {{
      ev.preventDefault();
      openEdit("effective");
    }} else if (ev.key === "n" && !readOnly) {{
      ev.preventDefault();
      openNew();
    }}
  }});

  window.addEventListener("hashchange", function () {{
    var hk = parseHashKey();
    if (hk && findItem(hk)) {{
      selectConv(hk, false);
      var el = document.querySelector('.conv-entry[data-conv-key="' + CSS.escape(hk) + '"]');
      if (el) el.scrollIntoView({{ block: "center" }});
    }}
  }});

  function boot() {{
    initSelection();
    syncToolbar();
    renderIndex();
    syncTabs();
    var hk = parseHashKey();
    if (hk) {{
      var el = document.querySelector('.conv-entry[data-conv-key="' + CSS.escape(hk) + '"]');
      if (el) el.scrollIntoView({{ block: "center" }});
    }}
  }}

  if (document.readyState === "loading") {{
    document.addEventListener("DOMContentLoaded", boot);
  }} else {{
    boot();
  }}
}})();
</script>"##,
    );

    page_shell(
        ws,
        td,
        "ledger",
        &format!("{} — Conventions", td.slug),
        chrome,
        &body_inner,
    )
}
