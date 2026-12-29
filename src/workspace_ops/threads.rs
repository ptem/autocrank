use crate::merkle::{WorkspaceEvaluation, parse_card_ref};
use crate::model::{CardKind, Lifecycle, ThreadStatus, VerificationMode};
use crate::workspace::Workspace;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Public interface of a single thread: explicit `exports`, cross-thread `boundary_cards`,
/// their union `public_cards`, and `terminal_cards` fallback (in-thread active sinks) for
/// collapsed swimlanes when a settled thread has no explicit exports or consumers yet.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ThreadInterface {
    pub explicit_exports: Vec<String>,
    pub boundary_cards: Vec<String>,
    pub public_cards: Vec<String>,
    pub terminal_cards: Vec<String>,
}

impl ThreadInterface {
    /// Cards to surface when a thread is rendered in collapsed-to-interface mode.
    pub fn collapsed_display_cards(&self) -> &[String] {
        if !self.public_cards.is_empty() {
            &self.public_cards
        } else {
            &self.terminal_cards
        }
    }
}

/// Directed inter-thread dependency edge flowing upstream `provider` -> downstream `consumer`
/// (matching `graph.rs`'s left-to-right topological edge direction).
#[derive(Debug, Clone, Serialize)]
pub struct ThreadEdge {
    /// Upstream foundation/provider thread slug.
    pub provider: String,
    /// Downstream consumer thread slug.
    pub consumer: String,
    /// Sorted, deduplicated `(provider_card, consumer_card)` active cross-thread dependencies.
    pub card_edges: Vec<(String, String)>,
    /// Distinct upstream cards in `provider` depended on by `consumer`.
    pub imported_cards: Vec<String>,
    /// True when `consumer` also declares `provider` in `thread.toml` `imports`.
    pub declared_import: bool,
}

impl ThreadEdge {
    pub fn summary(&self) -> String {
        if self.card_edges.is_empty() {
            "declared import".to_string()
        } else {
            let imp = if self.declared_import {
                " + import"
            } else {
                ""
            };
            format!(
                "{} dep(s) on {}{imp}",
                self.card_edges.len(),
                self.imported_cards.join(", ")
            )
        }
    }
}

/// Advisory record for two threads that have active card dependencies in both directions.
#[derive(Debug, Clone, Serialize)]
pub struct MutualThreadCoupling {
    pub thread_a: String,
    pub thread_b: String,
    pub a_to_b_edges: usize,
    pub b_to_a_edges: usize,
}

/// Workspace-wide inter-thread dependency graph derived from card `deps` and optional `imports`.
#[derive(Debug, Clone, Serialize)]
pub struct ThreadGraph {
    /// Foundational upstream providers first, downstream consumers last (cycle-safe, deterministic).
    pub topo_order: Vec<String>,
    /// Longest-path left-to-right column index per thread (`0` = root foundations) for landscape layout.
    pub layers: BTreeMap<String, usize>,
    /// Directed edges (`provider` -> `consumer`).
    pub edges: Vec<ThreadEdge>,
    /// Cycle-breaking `(provider, consumer)` edges for back-edge arc routing on the Thread Map.
    pub back_edges: Vec<(String, String)>,
    /// Pairs of threads with bidirectional active card dependencies.
    pub mutual_couplings: Vec<MutualThreadCoupling>,
    /// Per-thread public interface (`exports`, `boundary_cards`, `public_cards`, `terminal_cards`).
    pub interfaces: BTreeMap<String, ThreadInterface>,
}

impl ThreadGraph {
    /// Upstream provider edges feeding into `slug`.
    pub fn upstream_of(&self, slug: &str) -> Vec<&ThreadEdge> {
        self.edges.iter().filter(|e| e.consumer == slug).collect()
    }

    /// Downstream consumer edges depending on `slug`.
    pub fn downstream_of(&self, slug: &str) -> Vec<&ThreadEdge> {
        self.edges.iter().filter(|e| e.provider == slug).collect()
    }
}

/// Shared per-thread progress & interface summary used by CLI (`thread list/show`), workspace
/// `context`, and future web views (Thread Map, topbar switcher, collapsible swimlanes).
#[derive(Debug, Clone, Serialize)]
pub struct ThreadSummary {
    pub slug: String,
    pub title: String,
    pub question: String,
    pub mode: VerificationMode,
    pub status: ThreadStatus,
    pub claims_total: usize,
    pub claims_ready: usize,
    pub claims_clean_green: usize,
    pub definitions_total: usize,
    pub definitions_ready: usize,
    pub examples_total: usize,
    pub examples_ready: usize,
    pub dead_ends: usize,
    pub blocked_cards: usize,
    pub frontier_count: usize,
    pub interface: ThreadInterface,
    pub imports: Vec<String>,
    pub upstream_threads: Vec<String>,
    pub downstream_threads: Vec<String>,
}

impl ThreadSummary {
    /// Compact human-readable progress string separating claims from definitions/examples.
    pub fn progress_label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.claims_total > 0 {
            if self.claims_clean_green > 0 && self.claims_clean_green < self.claims_ready {
                parts.push(format!(
                    "{}/{} claims ready ({} clean)",
                    self.claims_ready, self.claims_total, self.claims_clean_green
                ));
            } else {
                parts.push(format!(
                    "{}/{} claims ready",
                    self.claims_ready, self.claims_total
                ));
            }
        }
        if self.definitions_total > 0 {
            let lbl = if self.definitions_total == 1 {
                "def"
            } else {
                "defs"
            };
            if self.definitions_ready == self.definitions_total {
                parts.push(format!("{} {lbl}", self.definitions_total));
            } else {
                parts.push(format!(
                    "{}/{} {lbl} ready",
                    self.definitions_ready, self.definitions_total
                ));
            }
        }
        if self.examples_total > 0 {
            let lbl = if self.examples_total == 1 {
                "ex"
            } else {
                "exs"
            };
            parts.push(format!("{} {lbl}", self.examples_total));
        }
        if parts.is_empty() {
            parts.push("0 cards".to_string());
        }
        if self.blocked_cards > 0 {
            parts.push(format!("{} blocked", self.blocked_cards));
        }
        parts.join(" · ")
    }
}

/// Build a canonical `ThreadSummary` for one thread (separating claims from definitions/examples
/// with the shared `is_ready()` and `is_blocked()` predicates).
pub fn summarize_thread(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    tg: &ThreadGraph,
    frontier_by_thread: &BTreeMap<String, usize>,
    slug: &str,
) -> Option<ThreadSummary> {
    let td = ws.threads.get(slug)?;
    let eval = ws_eval.threads.get(slug)?;
    let mut claims_total = 0usize;
    let mut claims_ready = 0usize;
    let mut claims_clean_green = 0usize;
    let mut definitions_total = 0usize;
    let mut definitions_ready = 0usize;
    let mut examples_total = 0usize;
    let mut examples_ready = 0usize;
    let mut dead_ends = 0usize;
    let mut blocked_cards = 0usize;

    for (cid, doc) in &td.claims {
        if doc.frontmatter.lifecycle != Lifecycle::Active {
            continue;
        }
        if doc.frontmatter.kind == CardKind::DeadEnd {
            dead_ends += 1;
            continue;
        }
        let st = &eval.states[cid];
        if st.is_blocked() {
            blocked_cards += 1;
        }
        match doc.frontmatter.kind {
            CardKind::Claim => {
                claims_total += 1;
                if st.is_ready() {
                    claims_ready += 1;
                }
                if st.is_clean_green {
                    claims_clean_green += 1;
                }
            }
            CardKind::Definition => {
                definitions_total += 1;
                if st.is_ready() {
                    definitions_ready += 1;
                }
            }
            CardKind::Example => {
                examples_total += 1;
                if st.is_ready() {
                    examples_ready += 1;
                }
            }
            CardKind::DeadEnd => {}
        }
    }

    Some(ThreadSummary {
        slug: slug.to_string(),
        title: td.config.title.clone(),
        question: td.config.question.clone(),
        mode: td.config.mode,
        status: td.config.status,
        claims_total,
        claims_ready,
        claims_clean_green,
        definitions_total,
        definitions_ready,
        examples_total,
        examples_ready,
        dead_ends,
        blocked_cards,
        frontier_count: frontier_by_thread.get(slug).copied().unwrap_or(0),
        interface: tg.interfaces.get(slug).cloned().unwrap_or_default(),
        imports: td.config.imports.clone(),
        upstream_threads: tg
            .upstream_of(slug)
            .into_iter()
            .map(|e| e.provider.clone())
            .collect(),
        downstream_threads: tg
            .downstream_of(slug)
            .into_iter()
            .map(|e| e.consumer.clone())
            .collect(),
    })
}

/// Return slugs of all threads in `ws` that are not `Parked`.
pub fn non_parked_thread_slugs(ws: &Workspace) -> BTreeSet<String> {
    ws.threads
        .iter()
        .filter(|(_, td)| td.config.status != ThreadStatus::Parked)
        .map(|(k, _)| k.clone())
        .collect()
}

/// Pick the preferred default landing thread for `/` and static HTML `index.html`:
/// first `Active` thread in topological order, then first `Settled`, then any remaining thread.
pub fn default_landing_thread_slug(ws: &Workspace) -> Option<String> {
    let tg = compute_thread_graph(ws);
    for want in [ThreadStatus::Active, ThreadStatus::Settled] {
        if let Some(slug) = tg.topo_order.iter().find(|s| {
            ws.threads
                .get(*s)
                .is_some_and(|td| td.config.status == want)
        }) {
            return Some(slug.clone());
        }
    }
    ws.threads.keys().next().cloned()
}

/// Derive the workspace-wide inter-thread dependency graph, public interfaces, landscape column
/// layers, cycle-breaking back edges, topological order, and bidirectional coupling advisories.
pub fn compute_thread_graph(ws: &Workspace) -> ThreadGraph {
    // Keyed by `(provider, consumer)` so edges flow upstream -> downstream.
    let mut edge_cards: BTreeMap<(String, String), BTreeSet<(String, String)>> = BTreeMap::new();
    let mut declared_pairs: BTreeSet<(String, String)> = BTreeSet::new();
    let mut boundary_by_thread: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for (t_slug, td) in &ws.threads {
        for imp in &td.config.imports {
            if imp != t_slug && ws.threads.contains_key(imp) {
                declared_pairs.insert((imp.clone(), t_slug.clone()));
            }
        }
        for (cid, doc) in &td.claims {
            if !doc.is_active_work_card() {
                continue;
            }
            for raw_dep in &doc.frontmatter.deps {
                let (dt, dc) = parse_card_ref(t_slug, raw_dep);
                if dt == t_slug || !ws.threads.contains_key(dt) {
                    continue;
                }
                if ws.card(dt, dc).is_some_and(|d| d.is_active_work_card()) {
                    edge_cards
                        .entry((dt.to_string(), t_slug.clone()))
                        .or_default()
                        .insert((dc.to_string(), cid.clone()));
                    boundary_by_thread
                        .entry(dt.to_string())
                        .or_default()
                        .insert(dc.to_string());
                }
            }
        }
    }

    let mut all_pairs: BTreeSet<(String, String)> = edge_cards.keys().cloned().collect();
    all_pairs.extend(declared_pairs.iter().cloned());

    let mut edges: Vec<ThreadEdge> = Vec::with_capacity(all_pairs.len());
    let mut active_edge_counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (provider, consumer) in all_pairs {
        let card_set = edge_cards
            .remove(&(provider.clone(), consumer.clone()))
            .unwrap_or_default();
        let imported_cards: Vec<String> = card_set
            .iter()
            .map(|(prov_c, _)| prov_c.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let card_edges: Vec<(String, String)> = card_set.into_iter().collect();
        if !card_edges.is_empty() {
            active_edge_counts.insert((provider.clone(), consumer.clone()), card_edges.len());
        }
        let declared_import = declared_pairs.contains(&(provider.clone(), consumer.clone()));
        edges.push(ThreadEdge {
            provider,
            consumer,
            card_edges,
            imported_cards,
            declared_import,
        });
    }

    let mut mutual_couplings: Vec<MutualThreadCoupling> = Vec::new();
    let mut seen_pairs: BTreeSet<(String, String)> = BTreeSet::new();
    for ((a, b), &ab) in &active_edge_counts {
        if let Some(&ba) = active_edge_counts.get(&(b.clone(), a.clone())) {
            let pair = if a < b {
                (a.clone(), b.clone())
            } else {
                (b.clone(), a.clone())
            };
            if seen_pairs.insert(pair.clone()) {
                let (a_to_b, b_to_a) = if a < b { (ab, ba) } else { (ba, ab) };
                mutual_couplings.push(MutualThreadCoupling {
                    thread_a: pair.0,
                    thread_b: pair.1,
                    a_to_b_edges: a_to_b,
                    b_to_a_edges: b_to_a,
                });
            }
        }
    }

    let mut interfaces: BTreeMap<String, ThreadInterface> = BTreeMap::new();
    for (t_slug, td) in &ws.threads {
        let explicit_exports: Vec<String> = td
            .config
            .exports
            .iter()
            .filter(|cid| td.claims.get(*cid).is_some_and(|d| d.is_active_work_card()))
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let boundary_cards: Vec<String> = boundary_by_thread
            .remove(t_slug)
            .unwrap_or_default()
            .into_iter()
            .collect();
        let mut public_set: BTreeSet<String> = explicit_exports.iter().cloned().collect();
        public_set.extend(boundary_cards.iter().cloned());

        // Compute in-thread active sinks (cards with zero in-thread active dependents) for
        // collapsed-lane fallback when `public_cards` is empty.
        let mut depended_in_thread: BTreeSet<String> = BTreeSet::new();
        for doc in td.claims.values() {
            if !doc.is_active_work_card() {
                continue;
            }
            for raw_dep in &doc.frontmatter.deps {
                let (dt, dc) = parse_card_ref(t_slug, raw_dep);
                if dt == t_slug {
                    depended_in_thread.insert(dc.to_string());
                }
            }
        }
        let terminal_cards: Vec<String> = td
            .claims
            .iter()
            .filter(|(cid, doc)| doc.is_active_work_card() && !depended_in_thread.contains(*cid))
            .map(|(cid, _)| cid.clone())
            .collect();

        interfaces.insert(
            t_slug.clone(),
            ThreadInterface {
                explicit_exports,
                boundary_cards,
                public_cards: public_set.into_iter().collect(),
                terminal_cards,
            },
        );
    }

    // Cycle-safe deterministic Kahn topological order + back_edges + longest-path landscape layers.
    let mut indeg: BTreeMap<String, usize> =
        ws.threads.keys().map(|k| (k.clone(), 0usize)).collect();
    let mut preds: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut succs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for e in &edges {
        if let Some(d) = indeg.get_mut(&e.consumer) {
            *d += 1;
        }
        preds
            .entry(e.consumer.clone())
            .or_default()
            .push(e.provider.clone());
        succs
            .entry(e.provider.clone())
            .or_default()
            .push(e.consumer.clone());
    }
    let mut placed: BTreeSet<String> = BTreeSet::new();
    let mut topo_order: Vec<String> = Vec::with_capacity(ws.threads.len());
    let mut back_edges: Vec<(String, String)> = Vec::new();
    let mut back_set: BTreeSet<(String, String)> = BTreeSet::new();

    while topo_order.len() < ws.threads.len() {
        let ready = indeg
            .iter()
            .find(|(k, d)| **d == 0 && !placed.contains(*k))
            .map(|(k, _)| k.clone());
        let slug = match ready {
            Some(s) => s,
            None => {
                let remaining: BTreeSet<String> = ws
                    .threads
                    .keys()
                    .filter(|k| !placed.contains(*k))
                    .cloned()
                    .collect();
                let Some(s) = crate::dag::pick_source_scc_break_node(&remaining, |k| {
                    succs.get(k).cloned().unwrap_or_default()
                }) else {
                    break;
                };
                if let Some(ps) = preds.get(&s) {
                    for p in ps {
                        if !placed.contains(p) && back_set.insert((p.clone(), s.clone())) {
                            back_edges.push((p.clone(), s.clone()));
                        }
                    }
                }
                s
            }
        };
        placed.insert(slug.clone());
        topo_order.push(slug.clone());
        if let Some(nexts) = succs.get(&slug) {
            for nxt in nexts {
                if let Some(d) = indeg.get_mut(nxt) {
                    *d = d.saturating_sub(1);
                }
            }
        }
    }

    let mut layers: BTreeMap<String, usize> = BTreeMap::new();
    for slug in &topo_order {
        let mut l = 0usize;
        if let Some(ps) = preds.get(slug) {
            for p in ps {
                if back_set.contains(&(p.clone(), slug.clone())) {
                    continue;
                }
                if let Some(&pl) = layers.get(p) {
                    l = l.max(pl + 1);
                }
            }
        }
        layers.insert(slug.clone(), l);
    }

    ThreadGraph {
        topo_order,
        layers,
        edges,
        back_edges,
        mutual_couplings,
        interfaces,
    }
}

/// Validate `exports` and `imports` across `thread.toml` files and detect mutual inter-thread coupling.
/// Returns `(structural_errors, non_blocking_warnings)`.
pub fn validate_thread_configs(
    ws: &Workspace,
    thread_filter: Option<&str>,
) -> (Vec<String>, Vec<String>) {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    for (t_slug, td) in &ws.threads {
        if let Some(tf) = thread_filter
            && t_slug != tf
        {
            continue;
        }
        let mut seen_exp = BTreeSet::new();
        for cid in &td.config.exports {
            if !seen_exp.insert(cid.as_str()) {
                warnings.push(format!(
                    "threads/{t_slug}/thread.toml: duplicate export `{cid}`"
                ));
                continue;
            }
            match td.claims.get(cid) {
                None => errors.push(format!(
                    "threads/{t_slug}/thread.toml: export `{cid}` does not exist in thread `{t_slug}`"
                )),
                Some(doc) if doc.frontmatter.kind == CardKind::DeadEnd => errors.push(format!(
                    "threads/{t_slug}/thread.toml: export `{cid}` cannot be a `dead_end` card"
                )),
                Some(doc) if doc.frontmatter.lifecycle != Lifecycle::Active => {
                    warnings.push(format!(
                        "threads/{t_slug}/thread.toml: exported card `{cid}` is `{}` (inactive exports are omitted from public interfaces)",
                        doc.frontmatter.lifecycle
                    ));
                }
                Some(_) => {}
            }
        }
        let mut seen_imp = BTreeSet::new();
        for imp in &td.config.imports {
            if !seen_imp.insert(imp.as_str()) {
                warnings.push(format!(
                    "threads/{t_slug}/thread.toml: duplicate import `{imp}`"
                ));
                continue;
            }
            if imp == t_slug {
                errors.push(format!(
                    "threads/{t_slug}/thread.toml: thread `{t_slug}` cannot import itself"
                ));
            } else if !ws.threads.contains_key(imp) {
                errors.push(format!(
                    "threads/{t_slug}/thread.toml: imported thread `{imp}` does not exist"
                ));
            }
        }
    }

    let tg = compute_thread_graph(ws);
    for mc in tg.mutual_couplings {
        if let Some(tf) = thread_filter
            && mc.thread_a != tf
            && mc.thread_b != tf
        {
            continue;
        }
        warnings.push(format!(
            "mutual cross-thread dependency between `{}` and `{}` ({} -> {}, {} -> {}): consider extracting shared prerequisites into a base thread",
            mc.thread_a,
            mc.thread_b,
            mc.thread_a,
            mc.a_to_b_edges,
            mc.thread_b,
            mc.b_to_a_edges,
        ));
    }

    (errors, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontier::{FrontierReason, compute_next_frontier};
    use crate::merkle::evaluate_workspace;
    use crate::model::{RefereeRecord, RefereeVerdict};
    use crate::refactor::{
        ThreadEditSpec, edit_thread_config, reopen_thread, set_thread_parked, settle_thread,
        update_thread_exports,
    };
    use crate::workspace::{
        CardLinkField, InitOptions, create_card_from_title, create_thread_with_imports,
        init_workspace_with_options, update_claim_link,
    };
    use crate::workspace_ops::{render_thread_context, render_workspace_context};
    use chrono::Utc;
    use std::fs;
    use tempfile::tempdir;

    fn mk_ws() -> tempfile::TempDir {
        let dir = tempdir().unwrap();
        init_workspace_with_options(
            dir.path(),
            &InitOptions {
                name: "multi-demo".into(),
                thread_slug: "base".into(),
                mode: VerificationMode::Informal,
                theme: None,
                tools: Vec::new(),
                with_nix: false,
                init_git: false,
            },
        )
        .unwrap();
        dir
    }

    fn stamp_referee(
        ws: &Workspace,
        thread: &str,
        card: &str,
        hash: &str,
        verdict: RefereeVerdict,
    ) {
        ws.update_evidence_strict_if_changed(thread, card, |ev| {
            ev.record_referee_pass(RefereeRecord {
                verdict,
                claim_hash: hash.to_string(),
                reviewer: "test-ref".into(),
                driver: None,
                model: None,
                model_family: None,
                effort: None,
                notes: "reviewed".into(),
                recorded_at: Utc::now(),
                check_file_hashes: BTreeMap::new(),
                unanchored_quote: false,
                proof_audit: None,
                check_audit: None,
                excerpt_coverage: None,
                eval_runs: Vec::new(),
                provenance: None,
            });
            Ok((true, ()))
        })
        .unwrap();
    }

    #[test]
    fn thread_graph_derives_edges_layers_interfaces_terminal_fallback_and_mutual_coupling() {
        let dir = mk_ws();
        let root = dir.path();
        create_thread_with_imports(
            root,
            "mid",
            "Middle layer",
            "Build on base",
            VerificationMode::Informal,
            vec!["base".into()],
        )
        .unwrap();
        create_thread_with_imports(
            root,
            "app",
            "Applications",
            "Use mid exports",
            VerificationMode::Informal,
            vec!["mid".into()],
        )
        .unwrap();

        create_card_from_title(
            root,
            "base",
            "Core setup",
            CardKind::Definition,
            Some("def1"),
        )
        .unwrap();
        create_card_from_title(
            root,
            "base",
            "Headline lemma",
            CardKind::Claim,
            Some("lem1"),
        )
        .unwrap();
        update_claim_link(root, "base", "lem1", CardLinkField::Deps, "def1", true).unwrap();
        update_thread_exports(root, "base", &["lem1".into()], false).unwrap();

        create_card_from_title(root, "mid", "Bridge claim", CardKind::Claim, Some("bridge"))
            .unwrap();
        update_claim_link(
            root,
            "mid",
            "bridge",
            CardLinkField::Deps,
            "base/def1",
            true,
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let tg = compute_thread_graph(&ws);
        assert_eq!(tg.topo_order, vec!["base", "mid", "app"]);
        assert_eq!(tg.layers["base"], 0);
        assert_eq!(tg.layers["mid"], 1);
        assert_eq!(tg.layers["app"], 2);
        assert!(tg.back_edges.is_empty());

        let base_iface = &tg.interfaces["base"];
        assert_eq!(base_iface.explicit_exports, vec!["lem1"]);
        assert_eq!(base_iface.boundary_cards, vec!["def1"]);
        assert_eq!(base_iface.public_cards, vec!["def1", "lem1"]);
        assert_eq!(base_iface.terminal_cards, vec!["lem1"]);

        // mid has no exports and no consumers yet -> collapsed_display_cards falls back to terminal_cards:
        assert_eq!(tg.interfaces["mid"].collapsed_display_cards(), &["bridge"]);

        let app_up = tg.upstream_of("app");
        assert_eq!(app_up.len(), 1);
        assert_eq!(app_up[0].provider, "mid");
        assert!(app_up[0].card_edges.is_empty());
        assert!(app_up[0].declared_import);

        // Introduce mutual coupling base -> mid (no card cycle):
        update_claim_link(
            root,
            "base",
            "lem1",
            CardLinkField::Deps,
            "mid/bridge",
            true,
        )
        .unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let tg2 = compute_thread_graph(&ws2);
        assert!(!tg2.back_edges.is_empty());
        let (errs, warns) = validate_thread_configs(&ws2, None);
        assert!(errs.is_empty(), "unexpected errors: {errs:?}");
        assert!(
            warns
                .iter()
                .any(|w| w.contains("mutual cross-thread dependency")),
            "expected mutual coupling warning, got: {warns:?}"
        );
    }

    #[test]
    fn settle_blocks_open_referee_gap_and_separates_claims_from_defs_in_summary() {
        let dir = mk_ws();
        let root = dir.path();
        create_card_from_title(root, "base", "Setup def", CardKind::Definition, Some("d1"))
            .unwrap();
        create_card_from_title(root, "base", "Base lemma", CardKind::Claim, Some("b1")).unwrap();
        create_thread_with_imports(
            root,
            "work",
            "Active inquiry",
            "Prove main result",
            VerificationMode::Informal,
            vec!["base".into()],
        )
        .unwrap();
        create_card_from_title(root, "work", "Main theorem", CardKind::Claim, Some("w1")).unwrap();
        update_thread_exports(root, "base", &["b1".into()], false).unwrap();

        // Plain RefereeGap MUST block settle even when --allow-unrefereed is true!
        let ws_gap = Workspace::load(root).unwrap();
        let eval_gap = evaluate_workspace(&ws_gap);
        let b1_hash = eval_gap.threads["base"].states["b1"].merkle_hash.clone();
        stamp_referee(&ws_gap, "base", "b1", &b1_hash, RefereeVerdict::Gap);
        assert!(
            settle_thread(root, "base", true).is_err(),
            "open RefereeGap must block settling even with --allow-unrefereed"
        );

        // Replace with clean PASS, then settle cleanly:
        fs::remove_file(root.join(".evidence/base/b1.json")).unwrap();
        let ws0 = Workspace::load(root).unwrap();
        stamp_referee(&ws0, "base", "b1", &b1_hash, RefereeVerdict::Pass);

        let rep = settle_thread(root, "base", false).unwrap();
        assert_eq!(rep.newly_locked, 2); // d1 + b1
        assert_eq!(rep.public_exports, vec!["b1"]);

        // Export is still allowed on a settled thread, while mode downgrade is blocked:
        update_thread_exports(root, "base", &["d1".into()], false).unwrap();
        assert!(
            edit_thread_config(
                root,
                "base",
                ThreadEditSpec {
                    mode: Some(VerificationMode::Formal),
                    ..Default::default()
                }
            )
            .is_err()
        );

        // Summary separates claims from definitions cleanly (1/1 claims ready · 1 def):
        let ws1 = Workspace::load(root).unwrap();
        let eval1 = evaluate_workspace(&ws1);
        let tg1 = compute_thread_graph(&ws1);
        let summary = summarize_thread(&ws1, &eval1, &tg1, &BTreeMap::new(), "base").unwrap();
        assert_eq!(summary.claims_total, 1);
        assert_eq!(summary.claims_ready, 1);
        assert_eq!(summary.definitions_total, 1);
        assert_eq!(summary.definitions_ready, 1);
        assert_eq!(summary.blocked_cards, 0);
        assert_eq!(summary.progress_label(), "1/1 claims ready · 1 def");

        // Workspace context shows settled foundation interface and work context shows upstream interface:
        let ws_ctx = render_workspace_context(&ws1);
        assert!(ws_ctx.contains("Settled Foundation Threads"));
        assert!(ws_ctx.contains("1/1 claims ready · 1 def"));
        let work_ctx = render_thread_context(&ws1, "work", None).unwrap();
        assert!(work_ctx.contains("## Upstream Thread Interfaces"));
        assert!(work_ctx.contains("`base/b1`"));

        // Tampering with a settled locked statement MUST still surface as Broken in default frontier:
        let b1_path = root.join("threads/base/cards/b1.md");
        let raw = fs::read_to_string(&b1_path).unwrap();
        let tampered = raw.replace(
            "State the precise claim, objects, maps, and reduction to the known classical case.",
            "Tampered statement.",
        );
        fs::write(&b1_path, tampered).unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let eval2 = evaluate_workspace(&ws2);
        let frontier = compute_next_frontier(&ws2, &eval2, None);
        assert!(
            frontier.iter().any(|f| f.thread == "base"
                && f.card == "b1"
                && f.reason == FrontierReason::Broken),
            "broken lock in settled thread must surface in default frontier: {frontier:?}"
        );

        // Reopen with --unlock-statements restores active status and unlocks active cards:
        let reopen_rep = reopen_thread(root, "base", true).unwrap();
        assert_eq!(reopen_rep.unlocked_cards, 2);
        set_thread_parked(root, "base", true).unwrap();
        let ws3 = Workspace::load(root).unwrap();
        assert_eq!(ws3.threads["base"].config.status, ThreadStatus::Parked);
        let eval3 = evaluate_workspace(&ws3);
        let frontier3 = compute_next_frontier(&ws3, &eval3, None);
        assert!(!frontier3.iter().any(|f| f.thread == "base"));
        set_thread_parked(root, "base", false).unwrap();
        assert_eq!(
            Workspace::load(root).unwrap().threads["base"].config.status,
            ThreadStatus::Active
        );
    }

    #[test]
    fn thread_graph_scc_cycle_breaking_coupling_direction_and_inactive_boundary_filter() {
        let dir = mk_ws();
        let root = dir.path();
        // Cycle {b_cyc, c_cyc} feeds downstream thread `a_down` (alphabetically first).
        create_thread_with_imports(
            root,
            "a_down",
            "Downstream",
            "Uses cycle",
            VerificationMode::Informal,
            vec![],
        )
        .unwrap();
        create_thread_with_imports(
            root,
            "b_cyc",
            "Cycle B",
            "B",
            VerificationMode::Informal,
            vec![],
        )
        .unwrap();
        create_thread_with_imports(
            root,
            "c_cyc",
            "Cycle C",
            "C",
            VerificationMode::Informal,
            vec![],
        )
        .unwrap();
        create_card_from_title(root, "a_down", "A1", CardKind::Claim, Some("a1")).unwrap();
        create_card_from_title(root, "b_cyc", "B1", CardKind::Claim, Some("b1")).unwrap();
        create_card_from_title(root, "b_cyc", "B2", CardKind::Claim, Some("b2")).unwrap();
        create_card_from_title(root, "b_cyc", "Dead B", CardKind::DeadEnd, Some("bdead")).unwrap();
        create_card_from_title(root, "c_cyc", "C1", CardKind::Claim, Some("c1")).unwrap();

        // b_cyc -> c_cyc (2 edges: b1->c1, b2->c1), c_cyc -> b_cyc (1 edge: c1->b1), b_cyc -> a_down (b1->a1).
        update_claim_link(root, "c_cyc", "c1", CardLinkField::Deps, "b_cyc/b1", true).unwrap();
        update_claim_link(root, "c_cyc", "c1", CardLinkField::Deps, "b_cyc/b2", true).unwrap();
        update_claim_link(root, "b_cyc", "b1", CardLinkField::Deps, "c_cyc/c1", true).unwrap();
        update_claim_link(root, "a_down", "a1", CardLinkField::Deps, "b_cyc/b1", true).unwrap();
        // Also link a1 -> b_cyc/bdead (DeadEnd must NOT leak into boundary_cards).
        update_claim_link(
            root,
            "a_down",
            "a1",
            CardLinkField::Deps,
            "b_cyc/bdead",
            true,
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let tg = compute_thread_graph(&ws);
        assert!(
            tg.layers["a_down"] > tg.layers["b_cyc"],
            "downstream a_down must sit after cycle source SCC b_cyc: {:?}",
            tg.layers
        );
        assert!(
            !tg.back_edges.contains(&("b_cyc".into(), "a_down".into())),
            "acyclic edge b_cyc -> a_down must not be a back-edge: {:?}",
            tg.back_edges
        );
        assert!(
            !tg.interfaces["b_cyc"]
                .boundary_cards
                .contains(&"bdead".into()),
            "DeadEnd card must not leak into boundary_cards: {:?}",
            tg.interfaces["b_cyc"].boundary_cards
        );
        let mc = tg
            .mutual_couplings
            .iter()
            .find(|m| m.thread_a == "b_cyc" && m.thread_b == "c_cyc")
            .expect("mutual coupling between b_cyc and c_cyc");
        assert_eq!(mc.a_to_b_edges, 2, "b_cyc -> c_cyc has 2 card edges");
        assert_eq!(mc.b_to_a_edges, 1, "c_cyc -> b_cyc has 1 card edge");
    }
}
