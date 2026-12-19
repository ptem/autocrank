use crate::graph::GraphNode;
use std::collections::{BTreeMap, VecDeque};

/// Compute exact transitive downstream `card:*` blast-radius counts for every node in `nodes`
/// using dense bitsets (`O(E * N / 64)` on DAGs, cycle-safe fixed-point fallback on cycles).
pub(super) fn compute_blast_cards(
    nodes: &[GraphNode],
    fwd: &[Vec<usize>],
    mut indeg: Vec<usize>,
) -> BTreeMap<String, usize> {
    let n = nodes.len();
    let words = n.div_ceil(64);
    let mut card_mask = vec![0u64; words];
    for (i, node) in nodes.iter().enumerate() {
        if node.node_kind == "card" {
            card_mask[i / 64] |= 1u64 << (i % 64);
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
    let or_children = |u: usize, bits: &mut [u64]| -> bool {
        let mut changed = false;
        let u_off = u * words;
        for &v in &fwd[u] {
            let (vw, vb, v_off) = (v / 64, 1u64 << (v % 64), v * words);
            if bits[u_off + vw] & vb == 0 {
                bits[u_off + vw] |= vb;
                changed = true;
            }
            for w in 0..words {
                let next = bits[u_off + w] | bits[v_off + w];
                if next != bits[u_off + w] {
                    bits[u_off + w] = next;
                    changed = true;
                }
            }
        }
        changed
    };
    if topo.len() == n {
        for &u in topo.iter().rev() {
            or_children(u, &mut bits);
        }
    } else {
        loop {
            let mut changed = false;
            for u in (0..n).rev() {
                if or_children(u, &mut bits) {
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    nodes
        .iter()
        .enumerate()
        .map(|(i, node)| {
            let off = i * words;
            let count = card_mask
                .iter()
                .enumerate()
                .map(|(w, &cm)| {
                    let mask = if w == i / 64 {
                        !(1u64 << (i % 64))
                    } else {
                        u64::MAX
                    };
                    (bits[off + w] & cm & mask).count_ones() as usize
                })
                .sum();
            (node.id.clone(), count)
        })
        .collect()
}
