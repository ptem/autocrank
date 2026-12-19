use crate::merkle::{CardKey, WorkspaceEvaluation, parse_card_ref};
use crate::model::{DerivedClaimState, EpistemicState, Lifecycle, TaintCategory};
use crate::workspace::Workspace;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Workspace-wide, card-only transitive ancestor map derived directly from raw `doc.frontmatter.deps`
/// across ALL cards regardless of `lifecycle` (matching `compute_hash` so an inactive intermediate
/// card cannot bypass same-wave ancestor/descendant rejection).
/// Keys and values are canonical `"thread/card"` strings.
pub fn compute_card_ancestors(ws: &Workspace) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for (t_slug, td) in &ws.threads {
        for c_id in td.claims.keys() {
            let start = CardKey::new(t_slug, c_id);
            let mut visited: BTreeSet<CardKey> = BTreeSet::new();
            let mut stack: Vec<CardKey> = vec![start.clone()];
            visited.insert(start.clone());
            let mut ancs: BTreeSet<String> = BTreeSet::new();
            while let Some(cur) = stack.pop() {
                let Some(doc) = ws.card(&cur.thread, &cur.card) else {
                    continue;
                };
                for raw in &doc.frontmatter.deps {
                    let (dt, dc) = parse_card_ref(&cur.thread, raw);
                    let dk = CardKey::new(dt, dc);
                    if ws.card(dt, dc).is_some() && visited.insert(dk.clone()) {
                        ancs.insert(dk.to_string());
                        stack.push(dk);
                    }
                }
            }
            out.insert(start.to_string(), ancs.into_iter().collect());
        }
    }
    out
}

/// Direct card-to-card dependency map (`"thread/card" -> ["thread/dep", ...]`, O(E) size)
/// for client-side ancestor/descendant swarm preflight checks without shipping O(N^2) closures.
pub fn compute_card_direct_deps(ws: &Workspace) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for (t_slug, td) in &ws.threads {
        for (c_id, doc) in &td.claims {
            let mut deps: Vec<String> = Vec::new();
            for raw in &doc.frontmatter.deps {
                let (dt, dc) = parse_card_ref(t_slug, raw);
                if ws.card(dt, dc).is_some() {
                    let s = format!("{dt}/{dc}");
                    if !deps.contains(&s) {
                        deps.push(s);
                    }
                }
            }
            if !deps.is_empty() {
                out.insert(format!("{t_slug}/{c_id}"), deps);
            }
        }
    }
    out
}

fn is_card_directly_unsettled(st: &DerivedClaimState) -> bool {
    !matches!(
        st.state,
        EpistemicState::RefereedPass
            | EpistemicState::FormalProved
            | EpistemicState::HumanVerified
            | EpistemicState::Definition
            | EpistemicState::Example
    ) || st.statement_lock_broken
        || st.has_failed_check
        || st.taint_entries.iter().any(|t| {
            t.direct
                && matches!(
                    t.category,
                    TaintCategory::Structural | TaintCategory::SuspectSource
                )
        })
}

/// For every card in `ws`, compute `(first_k_display_names, total_open_upstream_count)` in a single
/// dense-bitset pass (`O(E * N / 64)` on DAGs, cycle-safe fixed-point fallback on cycles) so large
/// Board renders never run O(V * (V + E)) DFSes or allocate O(V^2) strings.
pub fn compute_open_upstream_previews(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    preview_limit: usize,
) -> BTreeMap<CardKey, (Vec<String>, usize)> {
    // Collect all card keys (existing + referenced missing deps) in sorted order.
    let mut keys: Vec<CardKey> = Vec::new();
    let mut key_to_idx: BTreeMap<CardKey, usize> = BTreeMap::new();
    let intern = |k: CardKey, keys: &mut Vec<CardKey>, map: &mut BTreeMap<CardKey, usize>| {
        if let Some(&i) = map.get(&k) {
            i
        } else {
            let i = keys.len();
            map.insert(k.clone(), i);
            keys.push(k);
            i
        }
    };
    for (t_slug, td) in &ws.threads {
        for (c_id, doc) in &td.claims {
            intern(CardKey::new(t_slug, c_id), &mut keys, &mut key_to_idx);
            for raw in &doc.frontmatter.deps {
                let (dt, dc) = parse_card_ref(t_slug, raw);
                intern(CardKey::new(dt, dc), &mut keys, &mut key_to_idx);
            }
        }
    }

    let n = keys.len();
    if n == 0 {
        return BTreeMap::new();
    }
    let words = n.div_ceil(64);
    let mut is_open_seed = vec![false; n];
    let mut deps_idx: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut fwd: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg: Vec<usize> = vec![0; n];

    for (i, k) in keys.iter().enumerate() {
        match (ws.card(&k.thread, &k.card), eval.card(&k.thread, &k.card)) {
            (Some(doc), Some(st)) => {
                if doc.frontmatter.lifecycle != Lifecycle::Active || is_card_directly_unsettled(st)
                {
                    is_open_seed[i] = true;
                }
                for raw in &doc.frontmatter.deps {
                    let (dt, dc) = parse_card_ref(&k.thread, raw);
                    let dk = CardKey::new(dt, dc);
                    if let Some(&u) = key_to_idx.get(&dk)
                        && u != i
                        && !deps_idx[i].contains(&u)
                    {
                        deps_idx[i].push(u);
                        fwd[u].push(i);
                        indeg[i] += 1;
                    }
                }
            }
            _ => {
                is_open_seed[i] = true;
            }
        }
    }

    let mut q: VecDeque<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    let mut topo = Vec::with_capacity(n);
    while let Some(u) = q.pop_front() {
        topo.push(u);
        for &v in &fwd[u] {
            indeg[v] -= 1;
            if indeg[v] == 0 {
                q.push_back(v);
            }
        }
    }

    let mut bits = vec![0u64; n * words];
    let or_parents = |v: usize, bits: &mut [u64]| -> bool {
        let mut changed = false;
        let v_off = v * words;
        for &u in &deps_idx[v] {
            if is_open_seed[u] {
                let (uw, ub) = (u / 64, 1u64 << (u % 64));
                if bits[v_off + uw] & ub == 0 {
                    bits[v_off + uw] |= ub;
                    changed = true;
                }
            }
            let u_off = u * words;
            for w in 0..words {
                let next = bits[v_off + w] | bits[u_off + w];
                if next != bits[v_off + w] {
                    bits[v_off + w] = next;
                    changed = true;
                }
            }
        }
        changed
    };
    if topo.len() == n {
        for &v in &topo {
            or_parents(v, &mut bits);
        }
    } else {
        loop {
            let mut changed = false;
            for v in 0..n {
                if or_parents(v, &mut bits) {
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    let mut out = BTreeMap::new();
    for (i, k) in keys.iter().enumerate() {
        if ws.card(&k.thread, &k.card).is_none() {
            continue;
        }
        let off = i * words;
        let mut total = 0usize;
        for w in 0..words {
            let mask = if w == i / 64 {
                !(1u64 << (i % 64))
            } else {
                u64::MAX
            };
            total += (bits[off + w] & mask).count_ones() as usize;
        }
        if total == 0 {
            if eval
                .card(&k.thread, &k.card)
                .is_some_and(DerivedClaimState::has_upstream_structural_taint)
                && let Some(doc) = ws.card(&k.thread, &k.card)
                && !doc.frontmatter.deps.is_empty()
            {
                let mut fb: BTreeSet<String> = BTreeSet::new();
                for raw in &doc.frontmatter.deps {
                    let (dt, dc) = parse_card_ref(&k.thread, raw);
                    fb.insert(CardKey::new(dt, dc).display_for(&k.thread));
                }
                let fb_total = fb.len();
                let preview = fb.into_iter().take(preview_limit).collect();
                out.insert(k.clone(), (preview, fb_total));
            }
            continue;
        }
        let mut preview = Vec::with_capacity(preview_limit.min(total));
        if preview_limit > 0 {
            for w in 0..words {
                let mask = if w == i / 64 {
                    !(1u64 << (i % 64))
                } else {
                    u64::MAX
                };
                let mut word = bits[off + w] & mask;
                while word != 0 && preview.len() < preview_limit {
                    let tz = word.trailing_zeros() as usize;
                    let idx = w * 64 + tz;
                    preview.push(keys[idx].display_for(&k.thread));
                    word &= word - 1;
                }
                if preview.len() >= preview_limit {
                    break;
                }
            }
            preview.sort();
        }
        out.insert(k.clone(), (preview, total));
    }
    out
}

/// Compute the sorted display names of unsettled upstream ancestor cards (relative to `thread`)
/// that keep `thread/card` from turning clean green even if its own checks and blind referee pass.
pub fn compute_open_upstream_deps(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    thread: &str,
    card: &str,
) -> Vec<String> {
    let start = CardKey::new(thread, card);
    let mut visited: BTreeSet<CardKey> = BTreeSet::new();
    visited.insert(start.clone());
    let mut stack: Vec<CardKey> = vec![start];
    let mut blockers: BTreeSet<String> = BTreeSet::new();

    while let Some(cur) = stack.pop() {
        let Some(doc) = ws.card(&cur.thread, &cur.card) else {
            continue;
        };
        for raw in &doc.frontmatter.deps {
            let (dt, dc) = parse_card_ref(&cur.thread, raw);
            let dk = CardKey::new(dt, dc);
            if !visited.insert(dk.clone()) {
                continue;
            }
            match eval.card(dt, dc) {
                Some(up_st) => {
                    let is_inactive = ws
                        .card(dt, dc)
                        .is_some_and(|d| d.frontmatter.lifecycle != Lifecycle::Active);
                    if is_inactive || is_card_directly_unsettled(up_st) {
                        blockers.insert(dk.display_for(thread));
                    }
                    stack.push(dk);
                }
                None => {
                    blockers.insert(dk.display_for(thread));
                }
            }
        }
    }

    if blockers.is_empty()
        && let Some(st) = eval.card(thread, card)
        && st.has_upstream_structural_taint()
        && let Some(doc) = ws.card(thread, card)
    {
        for raw in &doc.frontmatter.deps {
            let (dt, dc) = parse_card_ref(thread, raw);
            blockers.insert(CardKey::new(dt, dc).display_for(thread));
        }
    }

    blockers.into_iter().collect()
}
