//! The strongly connected components of a graph, without recursion.

/// The groups of nodes that reach each other: components of more than one
/// node, and nodes with an edge to themselves. `edges[n]` lists where the
/// edges of node `n` lead.
pub(super) fn cyclic_groups(edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    const UNSEEN: usize = usize::MAX;
    let mut order = vec![UNSEEN; edges.len()];
    let mut low = vec![0; edges.len()];
    let mut on_path = vec![false; edges.len()];
    let mut path = Vec::new();
    let mut groups = Vec::new();
    let mut next = 0;
    // Each frame is a node and the number of its edges that are done.
    let mut frames: Vec<(usize, usize)> = Vec::new();
    for start in 0..edges.len() {
        if order[start] != UNSEEN {
            continue;
        }
        frames.push((start, 0));
        while let Some(&mut (node, ref mut done)) = frames.last_mut() {
            if *done == 0 && order[node] == UNSEEN {
                order[node] = next;
                low[node] = next;
                next += 1;
                path.push(node);
                on_path[node] = true;
            }
            if let Some(&to) = edges[node].get(*done) {
                *done += 1;
                if order[to] == UNSEEN {
                    frames.push((to, 0));
                } else if on_path[to] {
                    low[node] = low[node].min(order[to]);
                }
                continue;
            }
            frames.pop();
            if let Some(&(parent, _)) = frames.last() {
                low[parent] = low[parent].min(low[node]);
            }
            if low[node] == order[node] {
                let at = path
                    .iter()
                    .rposition(|&n| n == node)
                    .expect("a node is on its path");
                let group = path.split_off(at);
                for &member in &group {
                    on_path[member] = false;
                }
                if group.len() > 1 || edges[node].contains(&node) {
                    groups.push(group);
                }
            }
        }
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::cyclic_groups;

    fn groups(edges: &[&[usize]]) -> Vec<Vec<usize>> {
        let edges: Vec<Vec<usize>> = edges.iter().map(|e| e.to_vec()).collect();
        let mut groups = cyclic_groups(&edges);
        groups.iter_mut().for_each(|g| g.sort_unstable());
        groups.sort();
        groups
    }

    #[test]
    fn finds_cycles_and_nothing_else() {
        assert!(groups(&[&[1], &[2], &[]]).is_empty());
        assert_eq!(groups(&[&[0], &[0]]), [vec![0]]);
        assert_eq!(
            groups(&[&[1], &[2], &[0, 3], &[4], &[3]]),
            [vec![0, 1, 2], vec![3, 4]]
        );
    }

    #[test]
    fn a_long_cycle_needs_no_stack() {
        let edges: Vec<Vec<usize>> = (0..200_000).map(|n| vec![(n + 1) % 200_000]).collect();
        assert_eq!(cyclic_groups(&edges).len(), 1);
    }
}
