//! Node identity is stable when the same file is built twice (plan T-FE-01:
//! "stable node identity (`NodeId`) that later passes can key by"; task
//! text: "node identity is stable when the same file is built twice").
//!
//! Two builds of the same text, whether by the builder or through the parser
//! core, give every node and token the same identity, kind and ranges, and an
//! identity taken from one tree finds the corresponding node in the other.
//! Cursors are equal only within one tree.

use std::collections::{HashMap, HashSet};

use ryo_syntax::tree::{NodeId, SyntaxElement, SyntaxNode};

use super::fixtures;
use super::generate::generate;
use super::lexer_modes;

/// Every element of the tree as (index, kind, full range, text range).
/// An element: its index, kind, full range and text range.
type Listed = (u32, ryo_syntax::SyntaxKind, (u32, u32), (u32, u32));

fn listing(root: &SyntaxNode) -> Vec<Listed> {
    std::iter::once(SyntaxElement::Node(root.clone()))
        .chain(root.descendants_with_tokens())
        .map(|e| {
            let index = match &e {
                SyntaxElement::Node(n) => n.id().index(),
                SyntaxElement::Token(t) => t.id().index(),
            };
            let (f, t) = (e.full_range(), e.text_range());
            (index, e.kind(), (f.start(), f.end()), (t.start(), t.end()))
        })
        .collect()
}

#[test]
fn building_the_same_file_twice_gives_the_same_identities() {
    for f in fixtures::all() {
        let a = f.root();
        let b = f.root();
        assert!(
            !a.tree().ptr_eq(b.tree()),
            "{}: two builds are two trees",
            f.name
        );
        assert_eq!(
            listing(&a),
            listing(&b),
            "{}: identities, kinds and ranges",
            f.name
        );
        assert_eq!(a.debug_dump(), b.debug_dump(), "{}: the dumps", f.name);
        for n in a.descendants() {
            let other = SyntaxNode::find(&b, n.id()).expect("the same identity in the second tree");
            assert_eq!(other.kind(), n.kind(), "{}", f.name);
            assert_eq!(other.full_range(), n.full_range(), "{}", f.name);
            assert_eq!(other.id(), n.id(), "{}", f.name);
            assert_ne!(
                other, n,
                "{}: cursors of different trees are not equal",
                f.name
            );
        }
    }
}

#[test]
fn identities_do_not_depend_on_reserving_room() {
    let s = generate(128 * 1024, 3);
    let a = SyntaxNode::new_root(s.build(true));
    let b = SyntaxNode::new_root(s.build(false));
    assert_eq!(listing(&a), listing(&b));
}

#[test]
fn identities_are_distinct_and_key_side_tables() {
    let root = fixtures::statements().root();
    let mut table: HashMap<NodeId, String> = HashMap::new();
    for n in root.descendants() {
        assert!(
            table.insert(n.id(), n.text().to_owned()).is_none(),
            "{:?} is unique",
            n.id()
        );
    }
    // A second build reads the table by identity.
    let again = fixtures::statements().root();
    for n in again.descendants() {
        assert_eq!(table.get(&n.id()).map(String::as_str), Some(n.text()));
    }
    let tokens: HashSet<u32> = root.tokens().map(|t| t.id().index()).collect();
    let nodes: HashSet<u32> = root.descendants().map(|n| n.id().index()).collect();
    assert!(
        tokens.is_disjoint(&nodes),
        "nodes and tokens share one numbering without overlap"
    );
}

#[test]
fn cursor_equality_is_per_tree_and_clones_share_the_tree() {
    let root = fixtures::fn_decl().root();
    let clone = root.clone();
    assert!(root.tree().ptr_eq(clone.tree()));
    assert_eq!(root, clone);
    let a = root.descendants().nth(3).expect("a node");
    let b = root.descendants().nth(3).expect("a node");
    assert_eq!(a, b, "two cursors on one element of one tree are equal");
    let tree = root.tree().clone();
    let again = SyntaxNode::new_root(tree);
    assert_eq!(
        again, root,
        "a root made from a clone of the tree is the same element of the same tree"
    );
    let other = fixtures::fn_decl().root();
    assert_ne!(
        other, root,
        "the same element of another tree is another cursor"
    );
    let ta = root.first_token().expect("a token");
    let tb = other.first_token().expect("a token");
    assert_eq!(ta.id(), tb.id());
    assert_ne!(ta, tb);
}

#[test]
fn parsing_the_same_file_twice_gives_the_same_identities() {
    let src = lexer_modes::MIXED_SRC;
    let a = lexer_modes::parse_mixed(src);
    let b = lexer_modes::parse_mixed(src);
    assert_eq!(a.diagnostics.len(), b.diagnostics.len());
    let (ra, rb) = (a.syntax(), b.syntax());
    assert_eq!(ra.print(), src);
    assert_eq!(listing(&ra), listing(&rb));
}
