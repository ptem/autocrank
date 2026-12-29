use crate::crystallize::{FigRevEntry, figure_has_revert_target, load_thread_figure_revisions};
use crate::markdown::{escape_html, extract_trail_refs};
use crate::merkle::WorkspaceEvaluation;
use crate::model::{CardKind, EpistemicState, NoteDoc};
use crate::web::types::{
    AccessMode, LabAssetItem, LabScriptItem, LabTouchpointItem, LabTouchpointKind,
    percent_encode_query,
};
use crate::workspace::{ThreadData, Workspace};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

const MAX_SCRIPT_PREVIEW_BYTES: usize = 24 * 1024;

const MAX_ASSET_WALK_DEPTH: usize = 32;

pub(super) fn collect_lab_assets(
    ws: &Workspace,
    td: &ThreadData,
    note_raw: &str,
) -> Vec<LabAssetItem> {
    let Ok(fig_dir) = crate::fsutil::verify_anchored_dir_chain(
        &ws.root,
        &format!("threads/{}/notes/figures", td.slug),
    ) else {
        return Vec::new();
    };
    let rev_map = load_thread_figure_revisions(&ws.root, &td.slug);
    let mut out = Vec::new();
    collect_lab_assets_rec(&fig_dir, &fig_dir, note_raw, &rev_map, 0, &mut out);
    out.sort_by(|a, b| b.referenced.cmp(&a.referenced).then(a.rel.cmp(&b.rel)));
    out
}

fn collect_lab_assets_rec(
    base: &Path,
    dir: &Path,
    note_raw: &str,
    rev_map: &BTreeMap<String, Vec<FigRevEntry>>,
    depth: usize,
    out: &mut Vec<LabAssetItem>,
) {
    if depth >= MAX_ASSET_WALK_DEPTH {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.path());
    for entry in entries {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let p = entry.path();
        if ft.is_dir() {
            collect_lab_assets_rec(base, &p, note_raw, rev_map, depth + 1, out);
            continue;
        }
        if !p.is_file() {
            continue;
        }
        let Ok(rel_p) = p.strip_prefix(base) else {
            continue;
        };
        let rel = rel_p.to_string_lossy().replace('\\', "/");
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if !matches!(ext.as_str(), "html" | "svg" | "png") {
            continue;
        }
        let Ok(md) = fs::metadata(&p) else {
            continue;
        };
        let mtime_ms = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let needle = format!("figures/{rel}");
        let referenced = note_raw.contains(&needle);
        let revs = rev_map.get(&rel).map(Vec::as_slice).unwrap_or(&[]);
        let rev_count = revs.len();
        let can_revert = figure_has_revert_target(revs, &p, md.len());
        out.push(LabAssetItem {
            rel,
            ext,
            mtime_ms,
            size_bytes: md.len(),
            referenced,
            rev_count,
            can_revert,
        });
    }
}

pub(super) fn collect_lab_scripts(ws: &Workspace, td: &ThreadData) -> Vec<LabScriptItem> {
    use std::io::Read;
    let Ok(script_dir) = crate::fsutil::verify_anchored_dir_chain(
        &ws.root,
        &format!("threads/{}/notes/scripts", td.slug),
    ) else {
        return Vec::new();
    };
    let Ok(rd) = fs::read_dir(&script_dir) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    paths.sort();
    let has_direnv = ws.root.join(".direnv").is_dir();
    let has_flake = ws.root.join("flake.nix").is_file();
    let mut out = Vec::new();
    for p in paths {
        let Ok(md) = fs::symlink_metadata(&p) else {
            continue;
        };
        if md.file_type().is_symlink() || !md.is_file() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let mut raw_bytes = Vec::new();
        if let Ok(f) = fs::File::open(&p) {
            let _ = f
                .take((MAX_SCRIPT_PREVIEW_BYTES + 1) as u64)
                .read_to_end(&mut raw_bytes);
        }
        let truncated = raw_bytes.len() > MAX_SCRIPT_PREVIEW_BYTES;
        let slice = if truncated {
            &raw_bytes[..MAX_SCRIPT_PREVIEW_BYTES]
        } else {
            &raw_bytes
        };
        let mut preview = String::from_utf8_lossy(slice).into_owned();
        if truncated {
            preview.push_str("\n# ... truncated preview (24 KiB cap) ...");
        }
        let rel_from_root = format!("threads/{}/notes/scripts/{name}", td.slug);
        let run_cmd = build_script_run_cmd(&ext, &rel_from_root, has_direnv, has_flake);
        let runnable = crate::runners::is_lab_script_runnable(ws, td, &ext);
        out.push(LabScriptItem {
            rel: name.to_string(),
            ext,
            size_bytes: md.len(),
            preview,
            run_cmd,
            runnable,
        });
    }
    out
}

fn build_script_run_cmd(ext: &str, rel_path: &str, has_direnv: bool, has_flake: bool) -> String {
    let runner = match ext {
        "py" => "python3",
        "sage" => "sage",
        "gp" => "gp -q",
        "sh" => "bash",
        "lean" => "lake env lean",
        _ => "python3",
    };
    let base = format!("{runner} {rel_path}");
    if has_direnv {
        format!("direnv exec . {base}")
    } else if has_flake {
        format!("nix develop --command {base}")
    } else {
        base
    }
}

pub(crate) fn collect_lab_assets_public(ws: &Workspace, td: &ThreadData) -> Vec<LabAssetItem> {
    collect_lab_assets(ws, td, "")
}

pub(crate) fn collect_lab_scripts_public(ws: &Workspace, td: &ThreadData) -> Vec<LabScriptItem> {
    collect_lab_scripts(ws, td)
}

pub(crate) fn collect_runnable_scripts_set(ws: &Workspace, td: &ThreadData) -> BTreeSet<String> {
    collect_lab_scripts(ws, td)
        .into_iter()
        .filter(|s| s.runnable)
        .map(|s| s.rel)
        .collect()
}

pub(super) fn collect_lab_touchpoints(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    note_raw: &str,
) -> Vec<LabTouchpointItem> {
    let refs = extract_trail_refs(note_raw);
    if refs.is_empty() {
        return Vec::new();
    }
    let mut seen_cards: BTreeSet<(String, String)> = BTreeSet::new();
    let mut seen_excerpts: BTreeSet<(String, String)> = BTreeSet::new();
    for r in &refs {
        if let Some((sid, ex)) = r.split_once('#') {
            if ws
                .library
                .excerpts
                .get(sid)
                .and_then(|m| m.get(ex))
                .is_some()
            {
                seen_excerpts.insert((sid.to_string(), ex.to_string()));
            }
            continue;
        }
        let (t_slug, c_slug) = match r.split_once('/') {
            Some((t, c)) => (t, c),
            None => (td.slug.as_str(), r.as_str()),
        };
        if ws.card(t_slug, c_slug).is_some() {
            seen_cards.insert((t_slug.to_string(), c_slug.to_string()));
        }
    }

    // Expand 1-hop Board links: direct deps, targeting dead ends, and cited excerpts.
    let direct_cards: Vec<(String, String)> = seen_cards.iter().cloned().collect();
    let mut extra_cards: BTreeSet<(String, String)> = BTreeSet::new();
    for (t_slug, c_slug) in &direct_cards {
        if let Some(doc) = ws.card(t_slug, c_slug) {
            for dep in &doc.frontmatter.deps {
                let (dt, dc) = dep
                    .split_once('/')
                    .unwrap_or((t_slug.as_str(), dep.as_str()));
                if ws.card(dt, dc).is_some() {
                    extra_cards.insert((dt.to_string(), dc.to_string()));
                }
            }
            for src in &doc.frontmatter.sources {
                if let Some((sid, ex)) = src.split_once('#')
                    && ws
                        .library
                        .excerpts
                        .get(sid)
                        .and_then(|m| m.get(ex))
                        .is_some()
                {
                    seen_excerpts.insert((sid.to_string(), ex.to_string()));
                }
            }
        }
        // Any DEAD card in the same thread targeting this card surfaces as a real warning cue.
        if let Some(t_data) = ws.threads.get(t_slug) {
            for (other_slug, other_doc) in &t_data.claims {
                if other_doc.frontmatter.kind == CardKind::DeadEnd
                    && other_doc
                        .frontmatter
                        .targets
                        .iter()
                        .any(|tgt| tgt == c_slug || tgt == &format!("{t_slug}/{c_slug}"))
                {
                    extra_cards.insert((t_slug.clone(), other_slug.clone()));
                }
            }
        }
    }
    seen_cards.extend(extra_cards);

    let mut warnings = Vec::new();
    let mut cards = Vec::new();
    let mut notations = Vec::new();

    for (t_slug, c_slug) in &seen_cards {
        let Some(doc) = ws.card(t_slug, c_slug) else {
            continue;
        };
        let key = format!("{t_slug}/{c_slug}");
        let st = ws_eval
            .threads
            .get(t_slug)
            .and_then(|te| te.states.get(c_slug));
        let status_lbl = st.map(|s| s.label.as_str()).unwrap_or("draft");
        let href = format!("/t/{}/c/{}", escape_html(t_slug), escape_html(c_slug));
        let peek = Some(format!("{t_slug}/{c_slug}"));
        let is_dead = doc.frontmatter.kind == CardKind::DeadEnd;
        let is_bad = st.is_some_and(|s| {
            s.has_failed_check
                || matches!(
                    s.state,
                    EpistemicState::Falsified
                        | EpistemicState::RefereeGap
                        | EpistemicState::Stale
                        | EpistemicState::Cycle
                )
        });
        if is_dead || is_bad {
            let tone = if is_dead
                || st.is_some_and(|s| s.has_failed_check || s.state == EpistemicState::Falsified)
            {
                "error"
            } else {
                "warning"
            };
            let meta = if is_dead {
                "DEAD obstruction".to_string()
            } else {
                status_lbl.to_string()
            };
            warnings.push(LabTouchpointItem {
                kind: LabTouchpointKind::Warning,
                key,
                label: doc.frontmatter.title.clone(),
                meta,
                href,
                peek_url: peek,
                tone,
            });
        } else {
            cards.push(LabTouchpointItem {
                kind: LabTouchpointKind::Card,
                key,
                label: doc.frontmatter.title.clone(),
                meta: format!(
                    "{} · {status_lbl}",
                    doc.frontmatter.kind.short_badge().unwrap_or("CLAIM")
                ),
                href,
                peek_url: peek,
                tone: "muted",
            });
        }
    }

    for (sid, ex) in &seen_excerpts {
        let Some(ex_doc) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex)) else {
            continue;
        };
        let key = format!("{sid}#{ex}");
        let href = format!("/library/{}/e/{}", escape_html(sid), escape_html(ex));
        let is_suspect = ex_doc.frontmatter.suspect;
        let fm_erratum = ex_doc.frontmatter.erratum_note();
        let has_erratum = fm_erratum.is_some()
            || ex_doc
                .notes_section
                .to_ascii_lowercase()
                .contains("erratum");
        let ex_modal = Some(format!("excerpt:{sid}#{ex}"));
        if is_suspect || has_erratum {
            let meta = format_excerpt_touchpoint_meta(is_suspect, fm_erratum);
            warnings.push(LabTouchpointItem {
                kind: LabTouchpointKind::Warning,
                key: key.clone(),
                label: ex_doc.frontmatter.title.clone(),
                meta,
                href,
                peek_url: ex_modal,
                tone: if is_suspect { "error" } else { "warning" },
            });
        } else {
            notations.push(LabTouchpointItem {
                kind: LabTouchpointKind::Notation,
                key: key.clone(),
                label: ex_doc.frontmatter.title.clone(),
                meta: format!(
                    "Notation · {}",
                    ws.library.effective_excerpt_status(sid, ex).short_label()
                ),
                href,
                peek_url: ex_modal,
                tone: "muted",
            });
        }
    }

    warnings.extend(cards);
    warnings.extend(notations);
    warnings
}

fn format_excerpt_touchpoint_meta(is_suspect: bool, fm_erratum: Option<&str>) -> String {
    if is_suspect {
        return "SUSPECT excerpt".to_string();
    }
    let Some(note) = fm_erratum else {
        return "Published erratum noted".to_string();
    };
    let first = note.lines().next().unwrap_or(note).trim();
    let snip: String = first.chars().take(72).collect();
    if first.chars().count() > 72 {
        format!("Erratum: {snip}…")
    } else {
        format!("Erratum: {snip}")
    }
}

pub(super) struct SideBenchCtx<'a> {
    pub td: &'a ThreadData,
    pub active_note: Option<&'a NoteDoc>,
    pub assets: &'a [LabAssetItem],
    pub scripts: &'a [LabScriptItem],
    pub touchpoints: &'a [LabTouchpointItem],
    pub mode: AccessMode,
    pub job_stream_html: &'a str,
    pub manuscript_block: &'a str,
}

pub(super) fn render_side_bench(ctx: SideBenchCtx<'_>) -> String {
    let SideBenchCtx {
        td,
        active_note,
        assets,
        scripts,
        touchpoints,
        mode,
        job_stream_html,
        manuscript_block,
    } = ctx;
    if active_note.is_some_and(NoteDoc::is_manuscript) {
        return format!(
            r#"<aside class="right-rail rr-pad" id="lab-side-bench">
  {job_stream_html}
  {manuscript_block}
  <div class="rail-block">
    <h2>Manuscript note</h2>
    <div class="small muted">Edit standalone <code>.tex</code> / <code>.typ</code> drafts here, compile PDFs, and run whole-manuscript audits.</div>
  </div>
</aside>"#
        );
    }

    let warn_cnt = touchpoints
        .iter()
        .filter(|t| t.kind == LabTouchpointKind::Warning)
        .count();
    let fig_cnt = assets.len();
    let scr_cnt = scripts.len();
    let tp_cnt = touchpoints.len();
    let default_tab = if !assets.is_empty() {
        "figure"
    } else if !touchpoints.is_empty() {
        "touchpoints"
    } else if !scripts.is_empty() {
        "script"
    } else {
        "touchpoints"
    };

    let fig_panel = render_figure_panel(&td.slug, assets, mode, default_tab == "figure");
    let scr_panel = render_script_panel(scripts, mode, default_tab == "script");
    let tp_panel = render_touchpoints_panel(&td.slug, touchpoints, default_tab == "touchpoints");
    let out_panel = r#"<div class="lab-bench-panel" data-bench-panel="outline" hidden>
  <div id="lab-outline-list" class="lab-outline-list">
    <div class="small muted" style="padding:8px">No sections in this note yet.</div>
  </div>
</div>"#;

    let fig_cnt_html = if fig_cnt > 0 {
        format!(r#" <span class="lab-tab-cnt">({fig_cnt})</span>"#)
    } else {
        r#" <span class="lab-tab-cnt"></span>"#.to_string()
    };
    let scr_cnt_html = if scr_cnt > 0 {
        format!(r#" <span class="lab-tab-cnt">({scr_cnt})</span>"#)
    } else {
        r#" <span class="lab-tab-cnt"></span>"#.to_string()
    };
    let tp_cnt_html = if warn_cnt > 0 {
        format!(r#" <span class="lab-tab-cnt">({tp_cnt} &middot; {warn_cnt})</span>"#)
    } else if tp_cnt > 0 {
        format!(r#" <span class="lab-tab-cnt">({tp_cnt})</span>"#)
    } else {
        r#" <span class="lab-tab-cnt"></span>"#.to_string()
    };

    format!(
        r#"<aside class="right-rail lab-bench" id="lab-side-bench" data-default-bench="{default_tab}">
  {job_stream_html}
  <div class="lab-bench-tabs" role="tablist" aria-label="Side Bench">
    <button type="button" class="lab-bench-tab" role="tab" aria-selected="false" data-bench-tab="outline">Outline</button>
    <button type="button" class="lab-bench-tab{f_act}" role="tab" aria-selected="{f_sel}" data-bench-tab="figure">Figures{fig_cnt_html}</button>
    <button type="button" class="lab-bench-tab{s_act}" role="tab" aria-selected="{s_sel}" data-bench-tab="script">Scripts{scr_cnt_html}</button>
    <button type="button" class="lab-bench-tab{t_act}" role="tab" aria-selected="{t_sel}" data-bench-tab="touchpoints">Links{tp_cnt_html}</button>
    <button type="button" class="lab-bench-close" id="lab-bench-close-btn" data-lab-close-bench="1" title="Close panel (Esc)" aria-label="Close panel">&times;</button>
  </div>
  <div class="lab-bench-body">
    {out_panel}
    {fig_panel}
    {scr_panel}
    {tp_panel}
  </div>
</aside>"#,
        f_act = if default_tab == "figure" {
            " active"
        } else {
            ""
        },
        f_sel = if default_tab == "figure" {
            "true"
        } else {
            "false"
        },
        s_act = if default_tab == "script" {
            " active"
        } else {
            ""
        },
        s_sel = if default_tab == "script" {
            "true"
        } else {
            "false"
        },
        t_act = if default_tab == "touchpoints" {
            " active"
        } else {
            ""
        },
        t_sel = if default_tab == "touchpoints" {
            "true"
        } else {
            "false"
        },
    )
}

fn asset_url(thread: &str, rel: &str) -> String {
    let encoded: String = rel
        .split('/')
        .map(percent_encode_query)
        .collect::<Vec<_>>()
        .join("/");
    format!("/t/{}/notes/asset/{encoded}", escape_html(thread))
}

fn render_figure_panel(
    thread: &str,
    assets: &[LabAssetItem],
    mode: AccessMode,
    active: bool,
) -> String {
    let hidden = if active { "" } else { " hidden" };
    let drop_zone = if mode.is_read_only() {
        String::new()
    } else {
        r#"<div id="lab-drop-zone" class="lab-drop-zone" tabindex="0" role="button" aria-label="Drop or select external drawing or plot">
  <strong>Drop or paste drawing / plot</strong>
  <div class="small muted">.svg, .png, or offline .html &rarr; <code>notes/figures/</code></div>
  <input type="file" id="lab-fig-file-inp" accept=".svg,.png,.html,image/svg+xml,image/png,text/html" hidden />
</div>"#
            .to_string()
    };
    if assets.is_empty() {
        return format!(
            r#"<div class="lab-bench-panel" data-bench-panel="figure"{hidden}>
  {drop_zone}
  <div class="lab-bench-empty">
    <div class="small"><strong>No figures in this thread yet.</strong></div>
    <div class="small muted">Drop <code>.svg</code>, <code>.png</code>, or single-file offline <code>.html</code> plots here and embed with <code>![caption](figures/plot.html)</code>.</div>
  </div>
</div>"#
        );
    }
    let first = &assets[0];
    let first_url = escape_html(&asset_url(thread, &first.rel));
    let first_rel_esc = escape_html(&first.rel);
    let stage_media = if first.ext == "html" {
        format!(
            r#"<iframe id="lab-fig-frame" sandbox="allow-scripts" referrerpolicy="no-referrer" class="lab-bench-frame" src="{first_url}" title="{first_rel_esc}"></iframe>"#
        )
    } else {
        format!(
            r#"<img id="lab-fig-img" class="lab-bench-img" src="{first_url}" alt="{first_rel_esc}" />"#
        )
    };
    let revert_btn = if mode.is_read_only() {
        String::new()
    } else {
        let hide_rev = if first.can_revert { "" } else { " hidden" };
        format!(
            r#"<button type="button" id="lab-fig-revert-btn" class="lab-mini-btn" data-lab-revert-fig="{first_rel_esc}"{hide_rev}>Revert</button>"#
        )
    };

    let mut ref_list = String::new();
    let mut other_list = String::new();
    let mut other_cnt = 0usize;
    for (idx, item) in assets.iter().enumerate() {
        let row = format!(
            r#"<button type="button" class="lab-asset-row{act}" data-lab-select-fig="{rel}" data-fig-ext="{ext}" data-fig-url="{url}" data-fig-revs="{revs}" data-fig-can-revert="{can_rev}">
  <span class="truncate">{rel}</span>
  <span class="mono small muted">{ext}</span>
</button>"#,
            act = if idx == 0 { " active" } else { "" },
            rel = escape_html(&item.rel),
            ext = escape_html(&item.ext),
            url = escape_html(&asset_url(thread, &item.rel)),
            revs = item.rev_count,
            can_rev = if item.can_revert { "1" } else { "0" },
        );
        if item.referenced {
            ref_list.push_str(&row);
        } else {
            other_cnt += 1;
            other_list.push_str(&row);
        }
    }
    let list_block = if ref_list.is_empty() {
        format!(
            r#"<div class="lab-asset-group">
  <div class="lab-group-lbl">Files in thread ({other_cnt})</div>
  <div class="lab-asset-list">{other_list}</div>
</div>"#
        )
    } else if other_list.is_empty() {
        format!(
            r#"<div class="lab-asset-group">
  <div class="lab-group-lbl">Referenced in trail</div>
  <div class="lab-asset-list">{ref_list}</div>
</div>"#
        )
    } else {
        format!(
            r#"<div class="lab-asset-group">
  <div class="lab-group-lbl">Referenced in trail</div>
  <div class="lab-asset-list">{ref_list}</div>
</div>
<details class="lab-other-assets">
  <summary class="small muted">Other files in thread ({other_cnt})</summary>
  <div class="lab-asset-list">{other_list}</div>
</details>"#
        )
    };

    let open_raw_href = if first.ext == "html" {
        format!("{first_url}?view=1")
    } else {
        first_url.clone()
    };
    let open_raw_link = if mode.is_static_export() {
        String::new()
    } else {
        format!(
            r#"<a id="lab-fig-open-raw" class="lab-mini-link" href="{open_raw_href}" target="_blank" rel="noopener">Open</a>"#
        )
    };

    format!(
        r#"<div class="lab-bench-panel" data-bench-panel="figure"{hidden}>
  {drop_zone}
  <div class="lab-stage-head">
    <code id="lab-fig-name" class="truncate">notes/figures/{first_rel_esc}</code>
    <div class="lab-stage-actions">
      {revert_btn}
      {open_raw_link}
    </div>
  </div>
  <div id="lab-fig-stale-bar" class="lab-fig-stale-bar" hidden>
    <span>Updated on disk</span>
    <button type="button" class="lab-mini-btn" id="lab-fig-reload-btn">Reload</button>
  </div>
  <div id="lab-fig-stage" class="lab-fig-stage" data-active-fig="{first_rel_esc}" data-active-ext="{ext}">
    {stage_media}
  </div>
  {list_block}
</div>"#,
        ext = escape_html(&first.ext),
    )
}

fn render_script_panel(scripts: &[LabScriptItem], mode: AccessMode, active: bool) -> String {
    let hidden = if active { "" } else { " hidden" };
    if scripts.is_empty() {
        return format!(
            r#"<div class="lab-bench-panel" data-bench-panel="script"{hidden}>
  <div class="lab-bench-empty">
    <div class="small"><strong>No scripts in <code>notes/scripts/</code> yet.</strong></div>
    <div class="small muted">Python, Sage, or PARI scripts in <code>notes/scripts/</code> can be run in-browser here and promoted to bound checks under <code>checks/</code>.</div>
  </div>
</div>"#
        );
    }
    let first = &scripts[0];
    let mut rows = String::new();
    for (idx, s) in scripts.iter().enumerate() {
        rows.push_str(&format!(
            r#"<button type="button" class="lab-asset-row{act}" data-lab-select-script="{rel}">
  <span class="truncate">{rel}</span>
  <span class="mono small muted">{sz} B</span>
</button>"#,
            act = if idx == 0 { " active" } else { "" },
            rel = escape_html(&s.rel),
            sz = s.size_bytes,
        ));
    }
    let run_btn = if !mode.is_read_only() {
        let hide_run = if first.runnable { "" } else { " hidden" };
        format!(
            r#"<button type="button" id="lab-script-run-btn" class="lab-mini-btn primary"{hide_run}>&#x25B6; Run</button>"#
        )
    } else {
        String::new()
    };
    let out_drawer = if !mode.is_read_only() {
        r#"  <div id="lab-script-out" class="lab-script-out" hidden>
    <div class="lab-script-out-head">
      <span id="lab-script-out-status" class="mono small">Running...</span>
      <span id="lab-script-out-fig-cue" class="lab-script-out-cue" hidden></span>
      <button type="button" id="lab-script-out-clear" class="lab-mini-btn">Hide</button>
    </div>
    <pre id="lab-script-out-log" class="lab-script-out-log"></pre>
  </div>"#
    } else {
        ""
    };
    format!(
        r#"<div class="lab-bench-panel" data-bench-panel="script"{hidden}>
  <div class="lab-stage-head">
    <code id="lab-script-name" class="truncate">notes/scripts/{name}</code>
    <div class="lab-stage-actions">
      {run_btn}
      <button type="button" id="lab-script-copy-cmd" class="lab-mini-btn" data-copy-text="{cmd}">Copy run cmd</button>
    </div>
  </div>
  <div class="lab-script-cmd-line mono small muted truncate" id="lab-script-cmd-preview" title="{cmd}">{cmd}</div>
{out_drawer}
  <pre id="lab-script-code" class="lab-script-code"><code>{code}</code></pre>
  <div class="lab-asset-group">
    <div class="lab-group-lbl">Scripts in thread ({cnt})</div>
    <div class="lab-asset-list">{rows}</div>
  </div>
</div>"#,
        name = escape_html(&first.rel),
        cmd = escape_html(&first.run_cmd),
        code = escape_html(&first.preview),
        cnt = scripts.len(),
    )
}

fn render_touchpoints_panel(thread: &str, items: &[LabTouchpointItem], active: bool) -> String {
    let hidden = if active { "" } else { " hidden" };
    if items.is_empty() {
        return format!(
            r#"<div class="lab-bench-panel" data-bench-panel="touchpoints"{hidden}>
  <div class="lab-bench-empty">
    <div class="small"><strong>No linked cards or sources yet.</strong></div>
    <div class="small muted">Reference a card with <code>[[slug]]</code> or cite a library excerpt with <code>[[source#slug]]</code> to surface linked cards, notation lookups, and dead-end warnings here.</div>
  </div>
</div>"#
        );
    }
    let t_esc = escape_html(thread);
    let mut warn_html = String::new();
    let mut card_html = String::new();
    let mut not_html = String::new();
    for item in items {
        let peek_attr = match item.peek_url.as_deref() {
            Some(raw) if raw.starts_with("excerpt:") => {
                let ex_key = &raw["excerpt:".len()..];
                let ex_esc = escape_html(ex_key);
                if let Some((sid, ex)) = ex_key.split_once('#') {
                    format!(
                        r#" data-excerpt-modal="{ex_esc}" data-peek-url="/library/{}/e/{}/preview-drawer?t={t_esc}""#,
                        escape_html(sid),
                        escape_html(ex)
                    )
                } else {
                    format!(r#" data-excerpt-modal="{ex_esc}""#)
                }
            }
            Some(card_ref) => format!(r#" data-card-modal="{}""#, escape_html(card_ref)),
            None => String::new(),
        };
        let row = format!(
            r#"<div class="lab-tp-row tone-{tone}">
  <a class="lab-tp-link" href="{href}"{peek_attr}>
    <div class="lab-tp-title truncate">{lbl}</div>
    <div class="lab-tp-meta mono small muted truncate">{key} &middot; {meta}</div>
  </a>
</div>"#,
            tone = item.tone,
            href = item.href,
            lbl = escape_html(&item.label),
            key = escape_html(&item.key),
            meta = escape_html(&item.meta),
        );
        match item.kind {
            LabTouchpointKind::Warning => warn_html.push_str(&row),
            LabTouchpointKind::Card => card_html.push_str(&row),
            LabTouchpointKind::Notation => not_html.push_str(&row),
        }
    }
    let mut sections = String::new();
    if !warn_html.is_empty() {
        sections.push_str(&format!(
            r#"<div class="lab-tp-group"><div class="lab-group-lbl tone-warn">Warnings &amp; dead ends</div>{warn_html}</div>"#
        ));
    }
    if !card_html.is_empty() {
        sections.push_str(&format!(
            r#"<div class="lab-tp-group"><div class="lab-group-lbl">Board cards</div>{card_html}</div>"#
        ));
    }
    if !not_html.is_empty() {
        sections.push_str(&format!(
            r#"<div class="lab-tp-group"><div class="lab-group-lbl">Notation &amp; sources</div>{not_html}</div>"#
        ));
    }
    format!(
        r#"<div class="lab-bench-panel" data-bench-panel="touchpoints"{hidden}>{sections}</div>"#
    )
}

pub(crate) fn render_lab_touchpoints_fragment(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    note_raw: &str,
    active: bool,
) -> (String, usize) {
    let items = collect_lab_touchpoints(ws, td, ws_eval, note_raw);
    let count = items.len();
    let html = render_touchpoints_panel(&td.slug, &items, active);
    (html, count)
}
