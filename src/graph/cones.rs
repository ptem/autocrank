use crate::graph::GraphNode;
use std::collections::BTreeMap;

/// Compute exact transitive downstream `card:*` blast-radius counts for every node in `nodes`
/// using dense bitsets (`O(E * N / 64)` on DAGs, cycle-safe fixed-point fallback on cycles).
pub(super) fn compute_blast_cards(
    nodes: &[GraphNode],
    fwd: &[Vec<usize>],
    indeg: Vec<usize>,
) -> BTreeMap<String, usize> {
    let n = nodes.len();
    let topo = crate::dag::kahn_topo_order(n, fwd, &indeg);
    let (bits, words) = crate::dag::compute_bitset_closure(n, fwd, &topo, true, |_| true);
    let mut card_mask = vec![0u64; words];
    for (i, node) in nodes.iter().enumerate() {
        if node.node_kind == "card" {
            card_mask[i / 64] |= 1u64 << (i % 64);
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
