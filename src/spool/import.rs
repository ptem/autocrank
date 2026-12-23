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
    pub dropped_edges: usize,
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

fn build_spec_from_reader<R: BufRead>(
    reader: R,
    opts: &SpoolImportOptions,
) -> Result<(SpoolBuildSpec, usize)> {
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
            ImportRecord::Manifest {
                name,
                kind,
                version,
                built_at,
                cite_key,
                bibtex,
                citation,
                url_template,
                locator_template,
            } => {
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
            ImportRecord::Scope {
                scope_id,
                standing_assumptions,
                defaults,
                symbols,
            } => {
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
                        },
                    );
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
                if !proof.trim().is_empty() || !notes.trim().is_empty() {
                    spec.bodies.insert(
                        id.clone(),
                        SpoolBody {
                            item_id: id.clone(),
                            proof_or_prose: proof,
                            notes,
                        },
                    );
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

    // Ensure every referenced scope_id exists (auto-create empty scope if omitted).
    let needed_scopes: Vec<String> = spec
        .items
        .values()
        .map(|i| i.scope_id.clone())
        .filter(|sid| !spec.scopes.contains_key(sid))
        .collect();
    for sid in needed_scopes {
        spec.scopes.insert(
            sid.clone(),
            SpoolScope {
                scope_id: sid,
                ..SpoolScope::default()
            },
        );
    }

    // Filter or reject dangling edges so corpus dumps stay clean.
    let mut dropped_edges = 0usize;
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
            dropped_edges += 1;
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
            dropped_edges += 1;
        }
    }
    spec.links = clean_links;

    spec.external_refs
        .retain(|e| items_ref.contains_key(&e.item_id));

    Ok((spec, dropped_edges))
}

/// Build and verify a deterministic `.spool` file from a JSONL stream.
pub fn import_spool_from_jsonl<R: BufRead>(
    reader: R,
    dest_path: &Path,
    opts: &SpoolImportOptions,
) -> Result<SpoolImportReport> {
    let (spec, dropped_edges) = build_spec_from_reader(reader, opts)?;
    let scopes = spec.scopes.len();
    let deps = spec.deps.len();
    let links = spec.links.len();
    let external_refs = spec.external_refs.len();
    let retired = spec.retired.len();
    let pack_name = spec.name.clone();
    let kind = spec.kind.clone();
    let version = spec.version.clone();

    let summary = build_spool_file(dest_path, &spec)?;
    let verified = SpoolReader::open(dest_path)?;
    let scan_flags = verified.scan_for_flags()?;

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
        dropped_edges,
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
        assert_eq!(rep.dropped_edges, 1);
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
}
