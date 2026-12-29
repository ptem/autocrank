//! Pure leaf graph algorithms (Kahn topological sort and dense `u64` bitset transitive closure).
//!
//! Leaf module: zero imports from any other `crate::*` module.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Compute Kahn topological order for a directed graph with `n` vertices and outgoing adjacency
/// `fwd` (`u -> v`) plus initial in-degrees `indeg`.
/// Returns all `n` vertices iff the graph is a DAG; otherwise returns only the acyclic prefix.
pub fn kahn_topo_order(n: usize, fwd: &[Vec<usize>], indeg: &[usize]) -> Vec<usize> {
    let mut rem = indeg.to_vec();
    let mut q: VecDeque<usize> = (0..n).filter(|&i| rem[i] == 0).collect();
    let mut topo = Vec::with_capacity(n);
    while let Some(u) = q.pop_front() {
        topo.push(u);
        for &v in &fwd[u] {
            rem[v] -= 1;
            if rem[v] == 0 {
                q.push_back(v);
            }
        }
    }
    topo
}

/// Propagate dense `u64` bitsets along `neighbors` (`O(E * N / 64)` single pass when `topo.len() == n`,
/// cycle-safe fixed-point fallback otherwise).
///
/// For each vertex `v` and each `u in neighbors[v]`, sets `u` in `bits[v]` when `include_seed(u)`
/// is true and ORs `bits[u]` into `bits[v]`. Set `reverse_topo = true` when `neighbors` points
/// forward (`fwd`, downstream closure) and `false` when `neighbors` points backward (`deps`, upstream closure).
pub fn compute_bitset_closure(
    n: usize,
    neighbors: &[Vec<usize>],
    topo: &[usize],
    reverse_topo: bool,
    include_seed: impl Fn(usize) -> bool,
) -> (Vec<u64>, usize) {
    let words = n.div_ceil(64);
    let mut bits = vec![0u64; n * words];
    let step = |v: usize, bits: &mut [u64]| -> bool {
        let mut changed = false;
        let v_off = v * words;
        for &u in &neighbors[v] {
            if include_seed(u) {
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
        if reverse_topo {
            for &v in topo.iter().rev() {
                step(v, &mut bits);
            }
        } else {
            for &v in topo {
                step(v, &mut bits);
            }
        }
    } else {
        loop {
            let mut changed = false;
            if reverse_topo {
                for v in (0..n).rev() {
                    if step(v, &mut bits) {
                        changed = true;
                    }
                }
            } else {
                for v in 0..n {
                    if step(v, &mut bits) {
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }
    (bits, words)
}

/// Deterministic priority-ordered Kahn topological sort over `Ord` keys (`deps[u]` lists the
/// prerequisites of `u`). Breaks ties by `(priority_key(&u), u)` ascending, and deterministically
/// appends any remaining cycle members sorted by `(priority_key(&u), u)`.
pub fn kahn_topo_sort_by_key<K, P, F>(
    nodes: &[K],
    deps: &BTreeMap<K, BTreeSet<K>>,
    mut priority_key: F,
) -> Vec<K>
where
    K: Ord + Clone,
    P: Ord,
    F: FnMut(&K) -> P,
{
    let node_set: BTreeSet<&K> = nodes.iter().collect();
    let mut indeg: BTreeMap<K, usize> = BTreeMap::new();
    for k in nodes {
        indeg.entry(k.clone()).or_insert(0);
    }
    let mut rev: BTreeMap<K, Vec<K>> = BTreeMap::new();
    for (dependent, ds) in deps {
        if !node_set.contains(dependent) {
            continue;
        }
        let mut seen_d = BTreeSet::new();
        for d in ds {
            if d != dependent && node_set.contains(d) && seen_d.insert(d) {
                if let Some(deg) = indeg.get_mut(dependent) {
                    *deg += 1;
                }
                rev.entry(d.clone()).or_default().push(dependent.clone());
            }
        }
    }

    let mut ready: BTreeSet<(P, K)> = indeg
        .iter()
        .filter(|&(_, &deg)| deg == 0)
        .map(|(k, _)| (priority_key(k), k.clone()))
        .collect();
    let mut order = Vec::with_capacity(indeg.len());
    while let Some((_, u)) = ready.pop_first() {
        order.push(u.clone());
        if let Some(children) = rev.get(&u) {
            for v in children {
                if let Some(deg) = indeg.get_mut(v) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        ready.insert((priority_key(v), v.clone()));
                    }
                }
            }
        }
    }

    if order.len() < indeg.len() {
        let placed: BTreeSet<K> = order.iter().cloned().collect();
        let mut rest: Vec<(P, K)> = indeg
            .keys()
            .filter(|k| !placed.contains(*k))
            .map(|k| (priority_key(k), k.clone()))
            .collect();
        rest.sort();
        order.extend(rest.into_iter().map(|(_, k)| k));
    }
    order
}

/// Choose a deterministic cycle-breaking node from `remaining` using iterative Tarjan SCC
/// decomposition over the induced subgraph (`u -> v` from `succs_fn`). Always returns the
/// smallest key (by `Ord`) inside a source SCC (an SCC with zero incoming edges from any other
/// remaining SCC), so acyclic downstream consumers of a cycle are never broken first.
pub(crate) fn pick_source_scc_break_node<K: Ord + Clone>(
    remaining: &BTreeSet<K>,
    succs_fn: impl Fn(&K) -> Vec<K>,
) -> Option<K> {
    let nodes: Vec<K> = remaining.iter().cloned().collect();
    let m = nodes.len();
    if m == 0 {
        return None;
    }
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); m];
    for (u, key) in nodes.iter().enumerate() {
        for v_key in succs_fn(key) {
            if let Ok(v) = nodes.binary_search(&v_key) {
                adj[u].push(v);
            }
        }
    }

    let mut index_counter = 0usize;
    let mut indices = vec![usize::MAX; m];
    let mut lowlink = vec![0usize; m];
    let mut on_stack = vec![false; m];
    let mut tarjan_stack: Vec<usize> = Vec::with_capacity(m);
    let mut scc_id = vec![usize::MAX; m];
    let mut scc_count = 0usize;
    let mut call_stack: Vec<(usize, usize)> = Vec::new();

    for start in 0..m {
        if indices[start] != usize::MAX {
            continue;
        }
        indices[start] = index_counter;
        lowlink[start] = index_counter;
        index_counter += 1;
        tarjan_stack.push(start);
        on_stack[start] = true;
        call_stack.push((start, 0));

        while let Some(&mut (u, ref mut ei)) = call_stack.last_mut() {
            if *ei < adj[u].len() {
                let v = adj[u][*ei];
                *ei += 1;
                if indices[v] == usize::MAX {
                    indices[v] = index_counter;
                    lowlink[v] = index_counter;
                    index_counter += 1;
                    tarjan_stack.push(v);
                    on_stack[v] = true;
                    call_stack.push((v, 0));
                } else if on_stack[v] {
                    lowlink[u] = lowlink[u].min(indices[v]);
                }
            } else {
                call_stack.pop();
                if let Some(&(parent, _)) = call_stack.last() {
                    lowlink[parent] = lowlink[parent].min(lowlink[u]);
                }
                if lowlink[u] == indices[u] {
                    while let Some(w) = tarjan_stack.pop() {
                        on_stack[w] = false;
                        scc_id[w] = scc_count;
                        if w == u {
                            break;
                        }
                    }
                    scc_count += 1;
                }
            }
        }
    }

    let mut scc_has_incoming = vec![false; scc_count];
    for (u, outs) in adj.iter().enumerate() {
        let su = scc_id[u];
        for &v in outs {
            let sv = scc_id[v];
            if su != sv {
                scc_has_incoming[sv] = true;
            }
        }
    }

    nodes
        .iter()
        .enumerate()
        .find(|&(u, _)| !scc_has_incoming[scc_id[u]])
        .map(|(_, k)| k.clone())
        .or_else(|| nodes.first().cloned())
}
