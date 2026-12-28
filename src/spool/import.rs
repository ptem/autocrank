//! Streaming JSONL interchange importer for building deterministic `.spool` files from
//! external corpus converters (Stacks Project, nLab, Kerodon, Mathlib, textbooks, etc.).

use super::builder::{BuiltSpoolSummary, SpoolBuildSpec, build_spool_file};
use super::reader::SpoolReader;
use super::schema::*;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::BufRead;
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct SpoolImportOptions {
    pub name: Option<String>,
    pub kind: Option<String>,
    pub version: Option<String>,
    pub built_at: Option<String>,
    pub strict_edges: bool,
    pub allow_overrides: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone)]
pub struct SpoolImportReport {
    pub pack_name: String,
    pub kind: String,
    pub version: String,
    pub summary: BuiltSpoolSummary,
    pub scopes: usize,
    pub deps: usize,
    pub links: usize,
    pub external_refs: usize,
    pub retired: usize,
    pub overridden_items: usize,
    pub overridden_scopes: usize,
    pub dropped_deps: usize,
    pub dropped_links: usize,
    pub dropped_external_refs: usize,
    pub undeclared_scopes: Vec<String>,
    pub scan_flags: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct SymbolInput {
    stem: String,
    #[serde(default)]
    tex: String,
    #[serde(default)]
    typst: String,
    #[serde(default)]
    definition: String,
    #[serde(default)]
    expanded_tex: String,
    #[serde(default)]
    expanded_typst: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "record", rename_all = "snake_case")]
enum ImportRecord {
    Manifest {
        name: Option<String>,
        kind: Option<String>,
        version: Option<String>,
        built_at: Option<String>,
        cite_key: Option<String>,
        bibtex: Option<String>,
        citation: Option<String>,
        url_template: Option<String>,
        locator_template: Option<String>,
    },
    Scope {
        scope_id: String,
        #[serde(default)]
        standing_assumptions: String,
        #[serde(default)]
        defaults: BTreeMap<String, String>,
        #[serde(default)]
        symbols: Vec<SymbolInput>,
    },
    Item {
        id: String,
        slug: Option<String>,
        kind: String,
        title: String,
        statement: String,
        #[serde(default)]
        proof: String,
        #[serde(default)]
        notes: String,
        scope_id: Option<String>,
        #[serde(default)]
        locator: String,
        #[serde(default)]
        aliases: Vec<String>,
        #[serde(default)]
        aliases_text: String,
        state: Option<String>,
        exported: Option<bool>,
        interface_hash: Option<String>,
        full_hash: Option<String>,
        #[serde(default)]
        origin_pack: String,
        #[serde(default)]
        origin_id: String,
    },
    Dep {
        from_id: String,
        to_id: String,
        #[serde(default)]
        origin_pack: String,
        #[serde(default)]
        origin_id: String,
    },
    Link {
        from_id: String,
        to_id: String,
        #[serde(default = "default_link_relation")]
        relation: String,
        #[serde(default)]
        anchor_text: String,
    },
    ExternalRef {
        item_id: String,
        authority: String,
        ref_key: String,
    },
    Retired {
        old_id: String,
        reason: String,
        #[serde(default)]
        targets: Vec<String>,
        #[serde(default)]
        note: String,
    },
    /// Partial field-merging patch for an existing item (safe for agent/manual overlays).
    ItemPatch {
        id: String,
        kind: Option<String>,
        title: Option<String>,
        statement: Option<String>,
        proof: Option<String>,
        notes: Option<String>,
        scope_id: Option<String>,
        locator: Option<String>,
        aliases: Option<Vec<String>>,
        aliases_text: Option<String>,
        state: Option<String>,
        exported: Option<bool>,
    },
    /// Additive patch for an existing scope (merges defaults and symbols without wiping earlier ones).
    ScopePatch {
        scope_id: String,
        standing_assumptions: Option<String>,
        #[serde(default)]
        defaults: BTreeMap<String, String>,
        #[serde(default)]
        symbols: Vec<SymbolInput>,
    },
}

fn default_link_relation() -> String {
    "ref".to_string()
}

fn sha256_hex_fields(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update((p.len() as u64).to_be_bytes());
        h.update(p.as_bytes());
    }
    format!("{:x}", h.finalize())
}

struct ParsedImport {
    spec: SpoolBuildSpec,
    overridden_items: usize,
    overridden_scopes: usize,
    dropped_deps: usize,
    dropped_links: usize,
    dropped_external_refs: usize,
    undeclared_scopes: Vec<String>,
}

fn apply_manifest_record(spec: &mut SpoolBuildSpec, opts: &SpoolImportOptions, rec: ImportRecord) {
    let ImportRecord::Manifest {
        name,
        kind,
        version,
        built_at,
        cite_key,
        bibtex,
        citation,
        url_template,
        locator_template,
    } = rec
    else {
        return;
    };
    if opts.name.is_none()
        && let Some(v) = name
    {
        spec.name = v;
    }
    if opts.kind.is_none()
        && let Some(v) = kind
    {
        spec.kind = v;
    }
    if opts.version.is_none()
        && let Some(v) = version
    {
        spec.version = v;
    }
    if opts.built_at.is_none()
        && let Some(v) = built_at
    {
        spec.built_at = v;
    }
    if cite_key.is_some() {
        spec.cite_key = cite_key;
    }
    if bibtex.is_some() {
        spec.bibtex = bibtex;
    }
    if citation.is_some() {
        spec.citation = citation;
    }
    if url_template.is_some() {
        spec.url_template = url_template;
    }
    if locator_template.is_some() {
        spec.locator_template = locator_template;
    }
}

fn apply_scope_record(
    spec: &mut SpoolBuildSpec,
    opts: &SpoolImportOptions,
    line_no: usize,
    rec: ImportRecord,
    overridden_scopes: &mut usize,
) -> Result<()> {
    let ImportRecord::Scope {
        scope_id,
        standing_assumptions,
        defaults,
        symbols,
    } = rec
    else {
        return Ok(());
    };
    let scope_id = scope_id.trim().to_string();
    if scope_id.is_empty() {
        bail!("line {line_no}: scope record has empty scope_id");
    }
    let mut sym_map = BTreeMap::new();
    for s in symbols {
        if !crate::fsutil::is_valid_convention_key(&s.stem) {
            bail!("line {line_no}: invalid symbol stem `{}`", s.stem);
        }
        sym_map.insert(
            s.stem.clone(),
            SpoolSymbol {
                scope_id: scope_id.clone(),
                stem: s.stem,
                tex: s.tex,
                typst: s.typst,
                definition: s.definition,
                expanded_tex: s.expanded_tex,
                expanded_typst: s.expanded_typst,
            },
        );
    }
    if spec.scopes.contains_key(&scope_id) {
        if !opts.allow_overrides {
            bail!(
                "line {line_no}: duplicate scope_id `{scope_id}` (pass `--allow-overrides` to overlay)"
            );
        }
        *overridden_scopes += 1;
    }
    spec.scopes.insert(
        scope_id.clone(),
        SpoolScope {
            scope_id,
            standing_assumptions,
            defaults,
            symbols: sym_map,
        },
    );
    Ok(())
}

fn apply_scope_patch(
    spec: &mut SpoolBuildSpec,
    line_no: usize,
    scope_id: String,
    standing_assumptions: Option<String>,
    defaults: BTreeMap<String, String>,
    symbols: Vec<SymbolInput>,
    overridden_scopes: &mut usize,
) -> Result<()> {
    let scope_id = scope_id.trim().to_string();
    if scope_id.is_empty() {
        bail!("line {line_no}: `scope_patch` requires a non-empty `scope_id`");
    }
    let existed = spec.scopes.contains_key(&scope_id);
    let entry = spec
        .scopes
        .entry(scope_id.clone())
        .or_insert_with(|| SpoolScope {
            scope_id: scope_id.clone(),
            ..SpoolScope::default()
        });
    if let Some(sa) = standing_assumptions {
        entry.standing_assumptions = sa;
    }
    for (k, v) in defaults {
        entry.defaults.insert(k, v);
    }
    for s in symbols {
        if !crate::fsutil::is_valid_convention_key(&s.stem) {
            bail!("line {line_no}: invalid symbol stem `{}`", s.stem);
        }
        entry.symbols.insert(
            s.stem.clone(),
            SpoolSymbol {
                scope_id: scope_id.clone(),
                stem: s.stem,
                tex: s.tex,
                typst: s.typst,
                definition: s.definition,
                expanded_tex: s.expanded_tex,
                expanded_typst: s.expanded_typst,
            },
        );
    }
    if existed {
        *overridden_scopes += 1;
    }
    Ok(())
}

fn apply_item_patch(
    spec: &mut SpoolBuildSpec,
    line_no: usize,
    rec: ImportRecord,
    overridden_items: &mut usize,
) -> Result<()> {
    let ImportRecord::ItemPatch {
        id,
        kind,
        title,
        statement,
        proof,
        notes,
        scope_id,
        locator,
        aliases,
        aliases_text,
        state,
        exported,
    } = rec
    else {
        return Ok(());
    };
    let Some(item) = spec.items.get_mut(&id) else {
        bail!("line {line_no}: `item_patch` references unknown item id `{id}`");
    };
    if let Some(k) = kind {
        item.kind = k;
    }
    if let Some(t) = title {
        item.title = t;
    }
    if let Some(s) = statement {
        item.statement = s;
    }
    if let Some(sc) = scope_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        item.scope_id = sc.to_string();
    }
    if let Some(loc) = locator {
        item.locator = loc;
    }
    if let Some(at) = aliases_text {
        item.aliases_text = at;
    } else if let Some(al) = aliases {
        item.aliases_text = al.join(" ");
    }
    if let Some(st) = state {
        item.state = SpoolItem::normalized_state(&st);
    }
    if let Some(ex) = exported {
        item.exported = ex;
    }

    let mut cur_proof = spec
        .bodies
        .get(&id)
        .map(|b| b.proof_or_prose.clone())
        .unwrap_or_default();
    let mut cur_notes = spec
        .bodies
        .get(&id)
        .map(|b| b.notes.clone())
        .unwrap_or_default();
    if let Some(p) = proof {
        cur_proof = p;
    }
    if let Some(n) = notes {
        cur_notes = n;
    }
    item.interface_hash = sha256_hex_fields(&[
        "autocrank-spool-item-v1",
        &item.kind,
        item.title.trim(),
        item.statement.trim(),
        &item.scope_id,
    ]);
    item.full_hash = sha256_hex_fields(&[&item.interface_hash, cur_proof.trim(), cur_notes.trim()]);
    if cur_proof.trim().is_empty() && cur_notes.trim().is_empty() {
        spec.bodies.remove(&id);
    } else {
        spec.bodies.insert(
            id.clone(),
            SpoolBody {
                item_id: id,
                proof_or_prose: cur_proof,
                notes: cur_notes,
            },
        );
    }
    *overridden_items += 1;
    Ok(())
}

fn scan_spec_in_memory(spec: &SpoolBuildSpec) -> Vec<String> {
    let mut by_code: BTreeMap<&'static str, String> = BTreeMap::new();
    for (k, v) in [
        ("name", Some(spec.name.as_str())),
        ("kind", Some(spec.kind.as_str())),
        ("version", Some(spec.version.as_str())),
        ("cite_key", spec.cite_key.as_deref()),
        ("bibtex", spec.bibtex.as_deref()),
        ("citation", spec.citation.as_deref()),
        ("url_template", spec.url_template.as_deref()),
        ("locator_template", spec.locator_template.as_deref()),
    ] {
        if let Some(val) = v
            && !val.is_empty()
        {
            crate::library::scan_text_field_into_flags(&format!("manifest/{k}"), val, &mut by_code);
        }
    }
    for (sid, sc) in &spec.scopes {
        crate::library::scan_text_field_into_flags(
            &format!("scope/{sid}"),
            &sc.standing_assumptions,
            &mut by_code,
        );
        for (k, v) in &sc.defaults {
            crate::library::scan_text_field_into_flags(
                &format!("scope_default/{sid}/{k}.key"),
                k,
                &mut by_code,
            );
            crate::library::scan_text_field_into_flags(
                &format!("scope_default/{sid}/{k}"),
                v,
                &mut by_code,
            );
        }
        for (stem, sym) in &sc.symbols {
            for (suffix, val) in [
                ("stem", sym.stem.as_str()),
                ("tex", sym.tex.as_str()),
                ("typst", sym.typst.as_str()),
                ("definition", sym.definition.as_str()),
                ("expanded_tex", sym.expanded_tex.as_str()),
                ("expanded_typst", sym.expanded_typst.as_str()),
            ] {
                if !val.trim().is_empty() {
                    crate::library::scan_text_field_into_flags(
                        &format!("scope_symbol/{sid}/{stem}.{suffix}"),
                        val,
                        &mut by_code,
                    );
                }
            }
        }
    }
    for (id, it) in &spec.items {
        for (suffix, val) in [
            ("id", it.id.as_str()),
            ("slug", it.slug.as_str()),
            ("kind", it.kind.as_str()),
            ("title", it.title.as_str()),
            ("statement", it.statement.as_str()),
            ("origin_pack", it.origin_pack.as_str()),
            ("origin_id", it.origin_id.as_str()),
            ("state", it.state.as_str()),
            ("locator", it.locator.as_str()),
            ("aliases", it.aliases_text.as_str()),
        ] {
            if !val.is_empty() {
                crate::library::scan_text_field_into_flags(
                    &format!("item/{id}.{suffix}"),
                    val,
                    &mut by_code,
                );
            }
        }
        for t in &it.taints {
            crate::library::scan_text_field_into_flags(
                &format!("item/{id}.taints"),
                &t.category,
                &mut by_code,
            );
            crate::library::scan_text_field_into_flags(
                &format!("item/{id}.taints"),
                &t.message,
                &mut by_code,
            );
        }
    }
    for (id, body) in &spec.bodies {
        crate::library::scan_text_field_into_flags(
            &format!("body/{id}"),
            &body.proof_or_prose,
            &mut by_code,
        );
        crate::library::scan_text_field_into_flags(
            &format!("notes/{id}"),
            &body.notes,
            &mut by_code,
        );
    }
    for link in &spec.links {
        if !link.anchor_text.is_empty() {
            crate::library::scan_text_field_into_flags(
                &format!("link/{}->{}", link.from_id, link.to_id),
                &link.anchor_text,
                &mut by_code,
            );
        }
    }
    for (old_id, ret) in &spec.retired {
        if !ret.reason.is_empty() {
            crate::library::scan_text_field_into_flags(
                &format!("retired/{old_id}.reason"),
                &ret.reason,
                &mut by_code,
            );
        }
        if !ret.note.is_empty() {
            crate::library::scan_text_field_into_flags(
                &format!("retired/{old_id}.note"),
                &ret.note,
                &mut by_code,
            );
        }
    }
    by_code
        .into_iter()
        .map(|(code, detail)| format!("{code}: {detail}"))
        .collect()
}

fn build_spec_from_reader<R: BufRead>(
    reader: R,
    opts: &SpoolImportOptions,
) -> Result<ParsedImport> {
    let mut spec = SpoolBuildSpec {
        name: opts.name.clone().unwrap_or_default(),
        kind: opts.kind.clone().unwrap_or_else(|| "corpus".to_string()),
        version: opts.version.clone().unwrap_or_else(|| "0.1.0".to_string()),
        built_at: opts
            .built_at
            .clone()
            .unwrap_or_else(|| chrono::Utc::now().to_rfc3339()),
        ..SpoolBuildSpec::default()
    };

    let mut overridden_items = 0usize;
    let mut overridden_scopes = 0usize;

    for (idx, line_res) in reader.lines().enumerate() {
        let line_no = idx + 1;
        let line = line_res.with_context(|| format!("read JSONL line {line_no}"))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let rec: ImportRecord = serde_json::from_str(trimmed)
            .with_context(|| format!("parse JSONL record on line {line_no}"))?;
        match rec {
            rec @ ImportRecord::Manifest { .. } => apply_manifest_record(&mut spec, opts, rec),
            rec @ ImportRecord::Scope { .. } => {
                apply_scope_record(&mut spec, opts, line_no, rec, &mut overridden_scopes)?
            }
            ImportRecord::ScopePatch {
                scope_id,
                standing_assumptions,
                defaults,
                symbols,
            } => {
                if !opts.allow_overrides {
                    bail!(
                        "line {line_no}: `scope_patch` record requires `--allow-overrides` to overlay"
                    );
                }
                apply_scope_patch(
                    &mut spec,
                    line_no,
                    scope_id,
                    standing_assumptions,
                    defaults,
                    symbols,
                    &mut overridden_scopes,
                )?;
            }
            rec @ ImportRecord::ItemPatch { .. } => {
                if !opts.allow_overrides {
                    bail!(
                        "line {line_no}: `item_patch` record requires `--allow-overrides` to overlay"
                    );
                }
                apply_item_patch(&mut spec, line_no, rec, &mut overridden_items)?;
            }
            ImportRecord::Item {
                id,
                slug,
                kind,
                title,
                statement,
                proof,
                notes,
                scope_id,
                locator,
                aliases,
                aliases_text,
                state,
                exported,
                interface_hash,
                full_hash,
                origin_pack,
                origin_id,
            } => {
                if !crate::identifiers::is_valid_spool_item_id(&id) {
                    bail!("line {line_no}: invalid spool item id `{id}`");
                }
                let scope_key = scope_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("root")
                    .to_string();
                let aliases_joined = if !aliases_text.trim().is_empty() {
                    aliases_text
                } else {
                    aliases.join(" ")
                };
                let iface = interface_hash.unwrap_or_else(|| {
                    sha256_hex_fields(&[
                        "autocrank-spool-item-v1",
                        &kind,
                        title.trim(),
                        statement.trim(),
                        &scope_key,
                    ])
                });
                let fhash = full_hash
                    .unwrap_or_else(|| sha256_hex_fields(&[&iface, proof.trim(), notes.trim()]));
                let default_state = if spec.kind.eq_ignore_ascii_case("corpus") {
                    "corpus"
                } else {
                    "unverified"
                };
                let eff_state =
                    SpoolItem::normalized_state(state.as_deref().unwrap_or(default_state));
                let item_slug = slug
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&id)
                    .to_string();
                if spec.items.contains_key(&id) {
                    if !opts.allow_overrides {
                        bail!(
                            "line {line_no}: duplicate item id `{id}` (pass `--allow-overrides` to overlay)"
                        );
                    }
                    overridden_items += 1;
                }
                if !proof.trim().is_empty() || !notes.trim().is_empty() {
                    spec.bodies.insert(
                        id.clone(),
                        SpoolBody {
                            item_id: id.clone(),
                            proof_or_prose: proof,
                            notes,
                        },
                    );
                } else {
                    // Never leave a stale body row behind when overriding an item with empty proof/notes.
                    spec.bodies.remove(&id);
                }
                spec.items.insert(
                    id.clone(),
                    SpoolItem {
                        id,
                        slug: item_slug,
                        kind,
                        title,
                        statement,
                        interface_hash: iface,
                        full_hash: fhash,
                        exported: exported.unwrap_or(true),
                        origin_pack,
                        origin_id,
                        state: eff_state,
                        taints: Vec::new(),
                        waived_gap: false,
                        scope_id: scope_key,
                        locator,
                        aliases_text: aliases_joined,
                    },
                );
            }
            ImportRecord::Dep {
                from_id,
                to_id,
                origin_pack,
                origin_id,
            } => {
                spec.deps.push(SpoolDep {
                    from_id,
                    to_id,
                    origin_pack,
                    origin_id,
                });
            }
            ImportRecord::Link {
                from_id,
                to_id,
                relation,
                anchor_text,
            } => {
                spec.links.push(SpoolLink {
                    from_id,
                    to_id,
                    relation,
                    anchor_text,
                });
            }
            ImportRecord::ExternalRef {
                item_id,
                authority,
                ref_key,
            } => {
                spec.external_refs.push(SpoolExternalRef {
                    item_id,
                    authority,
                    ref_key,
                });
            }
            ImportRecord::Retired {
                old_id,
                reason,
                targets,
                note,
            } => {
                spec.retired.insert(
                    old_id.clone(),
                    SpoolRetired {
                        old_id,
                        reason,
                        targets,
                        note,
                    },
                );
            }
        }
    }

    if spec.name.trim().is_empty() {
        bail!("missing spool `name` (provide it in a `manifest` record or via `--name`)");
    }
    if spec.items.is_empty() {
        bail!("JSONL input contains zero `item` records");
    }

    // Ensure every referenced scope_id exists (auto-create empty scope if omitted, but report it).
    let mut undeclared_scopes: Vec<String> = spec
        .items
        .values()
        .map(|i| i.scope_id.clone())
        .filter(|sid| !spec.scopes.contains_key(sid))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    for sid in &undeclared_scopes {
        spec.scopes.insert(
            sid.clone(),
            SpoolScope {
                scope_id: sid.clone(),
                ..SpoolScope::default()
            },
        );
    }
    undeclared_scopes.retain(|s| s != "root");

    // Filter or reject dangling edges so corpus dumps stay clean.
    let mut dropped_deps = 0usize;
    let mut dropped_links = 0usize;
    let items_ref = &spec.items;
    let mut clean_deps = Vec::with_capacity(spec.deps.len());
    for d in spec.deps {
        if items_ref.contains_key(&d.from_id) && items_ref.contains_key(&d.to_id) {
            clean_deps.push(d);
        } else if opts.strict_edges {
            bail!(
                "dangling dep edge `{}` -> `{}` (one or both items missing)",
                d.from_id,
                d.to_id
            );
        } else {
            dropped_deps += 1;
        }
    }
    spec.deps = clean_deps;

    let mut clean_links = Vec::with_capacity(spec.links.len());
    for l in spec.links {
        if items_ref.contains_key(&l.from_id) && items_ref.contains_key(&l.to_id) {
            clean_links.push(l);
        } else if opts.strict_edges {
            bail!(
                "dangling link edge `{}` -> `{}` (one or both items missing)",
                l.from_id,
                l.to_id
            );
        } else {
            dropped_links += 1;
        }
    }
    spec.links = clean_links;

    let before_ext = spec.external_refs.len();
    spec.external_refs
        .retain(|e| items_ref.contains_key(&e.item_id));
    let dropped_external_refs = before_ext.saturating_sub(spec.external_refs.len());

    Ok(ParsedImport {
        spec,
        overridden_items,
        overridden_scopes,
        dropped_deps,
        dropped_links,
        dropped_external_refs,
        undeclared_scopes,
    })
}

/// Build and verify a deterministic `.spool` file from a JSONL stream.
pub fn import_spool_from_jsonl<R: BufRead>(
    reader: R,
    dest_path: &Path,
    opts: &SpoolImportOptions,
) -> Result<SpoolImportReport> {
    let parsed = build_spec_from_reader(reader, opts)?;
    let spec = parsed.spec;
    super::builder::validate_spool_build_spec(&spec)?;
    let scopes = spec.scopes.len();
    let deps = spec.deps.len();
    let links = spec.links.len();
    let external_refs = spec.external_refs.len();
    let retired = spec.retired.len();
    let pack_name = spec.name.clone();
    let kind = spec.kind.clone();
    let version = spec.version.clone();

    let (summary, scan_flags) = if opts.dry_run {
        let exported_items = spec.items.values().filter(|i| i.exported).count();
        let vendored_items = spec.items.len().saturating_sub(exported_items);
        let flags = scan_spec_in_memory(&spec);
        (
            BuiltSpoolSummary {
                file_sha256: "dry-run".to_string(),
                content_hash: "dry-run".to_string(),
                exported_items,
                vendored_items,
            },
            flags,
        )
    } else {
        let sum = build_spool_file(dest_path, &spec)?;
        let verified = SpoolReader::open(dest_path)?;
        let flags = verified.scan_for_flags()?;
        (sum, flags)
    };

    Ok(SpoolImportReport {
        pack_name,
        kind,
        version,
        summary,
        scopes,
        deps,
        links,
        external_refs,
        retired,
        overridden_items: parsed.overridden_items,
        overridden_scopes: parsed.overridden_scopes,
        dropped_deps: parsed.dropped_deps,
        dropped_links: parsed.dropped_links,
        dropped_external_refs: parsed.dropped_external_refs,
        undeclared_scopes: parsed.undeclared_scopes,
        scan_flags,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn jsonl_import_builds_valid_verified_spool() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("mini-stacks.spool");
        let jsonl = r#"
{"record":"manifest","name":"stacks","kind":"corpus","version":"2026-04-01","cite_key":"stacks-project","url_template":"https://stacks.math.columbia.edu/tag/{id}","locator_template":"Tag {id}","built_at":"2026-04-01T00:00:00Z"}
{"record":"scope","scope_id":"root","standing_assumptions":"All rings are commutative with 1.","defaults":{"ring":"commutative_unital"},"symbols":[{"stem":"cO","tex":"\\mathcal{O}","definition":"Structure sheaf"}]}
{"record":"item","id":"01V8","kind":"definition","title":"Smooth morphisms","statement":"A morphism $f: X \\to S$ is smooth if it is locally of finite presentation and formally smooth.","aliases":["morphisms-definition-smooth"]}
{"record":"item","id":"01W6","kind":"lemma","title":"Base change for smooth morphisms","statement":"A base change of a smooth morphism is smooth.","proof":"Follows from Definition 01V8.","aliases":["morphisms-lemma-base-change-smooth"]}
{"record":"dep","from_id":"01W6","to_id":"01V8"}
{"record":"link","from_id":"01W6","to_id":"01V8","relation":"ref","anchor_text":"Definition 01V8"}
{"record":"link","from_id":"01W6","to_id":"ZZZZ","relation":"ref"}
{"record":"external_ref","item_id":"01W6","authority":"stacks_label","ref_key":"morphisms-lemma-base-change-smooth"}
"#;
        let rep = import_spool_from_jsonl(Cursor::new(jsonl), &out, &SpoolImportOptions::default())
            .unwrap();
        assert_eq!(rep.pack_name, "stacks");
        assert_eq!(rep.summary.exported_items, 2);
        assert_eq!(rep.deps, 1);
        assert_eq!(rep.links, 1);
        assert_eq!(rep.dropped_links, 1);
        assert!(rep.scan_flags.is_empty());

        let reader = SpoolReader::open(&out).unwrap();
        let item = reader.get_item("01W6").unwrap().unwrap();
        assert_eq!(reader.manifest().format_locator(&item), "Tag 01W6");
        assert_eq!(
            reader.manifest().format_item_url(&item).as_deref(),
            Some("https://stacks.math.columbia.edu/tag/01W6")
        );
        let hits = reader
            .search_fts("stacks", "smooth base change", 10)
            .unwrap();
        assert!(hits.iter().any(|h| h.id == "01W6"));
    }

    #[test]
    fn jsonl_import_patch_overrides_and_dry_run_manifest_validation() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("patch-test.spool");
        // Dry-run rejects invalid pack name just like real import.
        let bad_name = r#"{"record":"manifest","name":"Bad Name!","kind":"corpus"}
{"record":"item","id":"a1","kind":"lemma","title":"T","statement":"S"}"#;
        assert!(
            import_spool_from_jsonl(
                Cursor::new(bad_name),
                &out,
                &SpoolImportOptions {
                    dry_run: true,
                    ..Default::default()
                }
            )
            .is_err()
        );
        let bad_scope = r#"{"record":"manifest","name":"demo","kind":"corpus"}
{"record":"scope","scope_id":"   "}
{"record":"item","id":"a1","kind":"lemma","title":"T","statement":"S"}"#;
        assert!(
            import_spool_from_jsonl(Cursor::new(bad_scope), &out, &SpoolImportOptions::default())
                .is_err(),
            "scope record with empty/whitespace scope_id must be rejected"
        );
        // Patch records require `--allow-overrides`.
        let with_patch = r#"{"record":"manifest","name":"demo","kind":"corpus"}
{"record":"item","id":"a1","kind":"lemma","title":"T","statement":"S"}
{"record":"scope_patch","scope_id":"root","standing_assumptions":"R is a ring."}
{"record":"item_patch","id":"a1","scope_id":"  root  ","title":"Updated"}"#;
        assert!(
            import_spool_from_jsonl(
                Cursor::new(with_patch),
                &out,
                &SpoolImportOptions::default()
            )
            .is_err()
        );
        // With `--allow-overrides`, new `scope_patch` does not miscount `overridden_scopes`, and `scope_id` is trimmed.
        let rep = import_spool_from_jsonl(
            Cursor::new(with_patch),
            &out,
            &SpoolImportOptions {
                allow_overrides: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(rep.overridden_scopes, 0);
        assert_eq!(rep.overridden_items, 1);
        let reader = SpoolReader::open(&out).unwrap();
        let item = reader.get_item("a1").unwrap().unwrap();
        assert_eq!(item.scope_id, "root");
        assert_eq!(item.title, "Updated");
    }
}
