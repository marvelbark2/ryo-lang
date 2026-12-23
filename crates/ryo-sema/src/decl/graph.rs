//! Which declarations reach each other.

use crate::ty::{DefId, Id};

/// The groups of nodes that reach each other: components of more than one
/// node, and nodes with an edge to themselves, each in ascending order, the
/// group with the lowest node first. `edges[n]` lists where the edges of node
/// `n` lead.
pub(super) fn groups(edges: &[Vec<u32>]) -> Vec<Vec<u32>> {
    const UNSEEN: u32 = u32::MAX;
    let mut order = vec![UNSEEN; edges.len()];
    let mut low = vec![0; edges.len()];
    let mut on_path = vec![false; edges.len()];
    let mut path: Vec<u32> = Vec::new();
    let mut groups = Vec::new();
    let mut next = 0;
    // Each frame is a node and the number of its edges that are done.
    let mut frames: Vec<(u32, usize)> = Vec::new();
    for start in 0..edges.len() as u32 {
        if order[start as usize] != UNSEEN {
            continue;
        }
        frames.push((start, 0));
        while let Some(&mut (node, ref mut done)) = frames.last_mut() {
            let n = node as usize;
            if order[n] == UNSEEN {
                (order[n], low[n]) = (next, next);
                next += 1;
                path.push(node);
                on_path[n] = true;
            }
            if let Some(&to) = edges[n].get(*done) {
                *done += 1;
                if order[to as usize] == UNSEEN {
                    frames.push((to, 0));
                } else if on_path[to as usize] {
                    low[n] = low[n].min(order[to as usize]);
                }
                continue;
            }
            frames.pop();
            if let Some(&(parent, _)) = frames.last() {
                let parent = parent as usize;
                low[parent] = low[parent].min(low[n]);
            }
            if low[n] == order[n] {
                let at = path.iter().rposition(|&one| one == node);
                let mut group = path.split_off(at.expect("a node is on its path"));
                for &member in &group {
                    on_path[member as usize] = false;
                }
                if group.len() > 1 || edges[n].contains(&node) {
                    group.sort_unstable();
                    groups.push(group);
                }
            }
        }
    }
    groups.sort_unstable();
    groups
}

/// The groups of definitions that reach each other, in the order of their
/// first members.
pub(super) fn def_groups(
    count: usize,
    edges: impl IntoIterator<Item = (DefId, DefId)>,
) -> Vec<Vec<DefId>> {
    let mut lists = vec![Vec::new(); count];
    for (from, to) in edges {
        lists[from.index()].push(to.index() as u32);
    }
    let groups = groups(&lists).into_iter();
    groups
        .map(|group| group.into_iter().map(|n| DefId::new(n as usize)).collect())
        .collect()
}
