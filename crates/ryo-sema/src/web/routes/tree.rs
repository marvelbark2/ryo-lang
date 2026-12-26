//! Following a path to the route that it leads to.
//!
//! The patterns of all routes stand in one tree, segment by segment. A search
//! goes down it with the path and takes at each node first the literal, then
//! the parameter, then the rest, which is the order of §12.2(7); where a way
//! ends without a route, it goes on with the next one left open. A node has one
//! node above it, so a search meets it at most once.
//!
//! Not chosen: to sort all patterns and take the first that fits, which looks
//! at every route for each path; and to have one tree for each verb and host,
//! as the router has, since a path in a program names neither (§13.5(3)).

use super::{Led, Piece, Route, Segment};
use rustc_hash::FxHashMap;

/// The patterns. An empty tree has no node, not even the first.
#[derive(Debug, Clone, Default)]
pub(super) struct Tree {
    nodes: Vec<Node>,
}

/// What can follow after the segments that lead here. Routes and nodes are
/// known by their places.
#[derive(Debug, Clone, Default)]
struct Node {
    literals: FxHashMap<Box<str>, usize>,
    param: Option<usize>,
    /// The first route that takes all the rest here.
    rest: Option<usize>,
    /// The first route whose pattern ends here.
    end: Option<usize>,
}

/// A way that a search can still take.
#[derive(Clone, Copy)]
enum Way {
    /// To a node, with so many pieces taken.
    Node(usize, usize),
    /// Into the rest of a route.
    Rest(usize),
}

impl Tree {
    /// The patterns of these routes, which are in the order of their
    /// definitions.
    pub(super) fn new(routes: &[Route]) -> Tree {
        let mut tree = Tree {
            nodes: vec![Node::default()],
        };
        for (place, route) in routes.iter().enumerate() {
            tree.insert(place, &route.path);
        }
        tree
    }

    fn insert(&mut self, route: usize, path: &[Segment]) {
        let mut at = 0;
        for segment in path {
            let next = self.nodes.len();
            let node = &mut self.nodes[at];
            at = match segment {
                Segment::Literal(text) => match node.literals.get(text) {
                    Some(&known) => known,
                    None => *node.literals.entry(text.clone()).or_insert(next),
                },
                Segment::Param(_) => *node.param.get_or_insert(next),
                // Nothing that is written behind it is ever reached.
                Segment::Rest(_) => {
                    node.rest.get_or_insert(route);
                    return;
                }
            };
            if at == next {
                self.nodes.push(Node::default());
            }
        }
        self.nodes[at].end.get_or_insert(route);
    }

    /// The most specific of the routes that the path leads to.
    pub(super) fn led(&self, routes: &[Route], path: &[Piece<'_>]) -> Option<Led> {
        // No segment is empty, and every piece has to be taken by one.
        if self.nodes.is_empty() || path.contains(&Piece::Literal("")) {
            return None;
        }
        let place = self.find(path)?;
        let mut holes = Vec::new();
        let mut left = path.iter();
        for segment in &routes[place].path {
            match segment {
                Segment::Literal(_) => {
                    left.next();
                }
                Segment::Param(param) => {
                    let is_hole = left.next() == Some(&Piece::Hole);
                    holes.extend(is_hole.then_some(*param));
                }
                Segment::Rest(param) => {
                    let taken = left.by_ref().filter(|piece| **piece == Piece::Hole);
                    holes.extend(taken.map(|_| *param));
                    break;
                }
            }
        }
        Some(Led {
            route: routes[place].def,
            holes,
        })
    }

    /// The place of that route.
    fn find(&self, path: &[Piece<'_>]) -> Option<usize> {
        let mut open = vec![Way::Node(0, 0)];
        while let Some(way) = open.pop() {
            let (node, taken) = match way {
                Way::Rest(route) => return Some(route),
                Way::Node(node, taken) => (&self.nodes[node], taken),
            };
            let Some(piece) = path.get(taken) else {
                if node.end.is_some() {
                    return node.end;
                }
                continue;
            };
            // The last one that is put there is the first to be tried.
            open.extend(node.rest.map(Way::Rest));
            open.extend(node.param.map(|next| Way::Node(next, taken + 1)));
            if let Piece::Literal(text) = piece
                && let Some(&next) = node.literals.get(*text)
            {
                open.push(Way::Node(next, taken + 1));
            }
        }
        None
    }
}
