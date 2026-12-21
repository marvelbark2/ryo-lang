//! Red cursors agree with each other and with the green tree on every node
//! and token of a tree (plan T-FE-01: "red nodes (parent pointers,
//! offsets)"; brief: "invariants tested").
//!
//! For every node: its children tile its full range in order, each child's
//! parent is the node, its ancestors end at the root, its identity is its
//! pre-order index and finds it again, and the green tree's queries by
//! identity return the cursor's kind and ranges. For every token: its gap
//! ends where its text begins, the previous token ends where its gap begins,
//! `next_token`/`prev_token` walk the tokens in order, and lookups by offset
//! and by range find it. The tree is compared throughout with the shape it
//! was built from.

use ryo_base::TextRange;
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::tree::{SyntaxElement, SyntaxNode, SyntaxToken};

use super::fixtures;
use super::generate::generate;
use super::support::Elem;

/// Checks every cursor invariant of the tree under `root`, which was built
/// from `shape`. Linear in the size of the tree, apart from `find`, which
/// is checked on a sample when the tree is large.
pub fn check_tree(name: &str, root: &SyntaxNode, shape: Option<&Elem>) {
    let tree = root.tree();
    assert!(root.parent().is_none(), "{name}: the root has no parent");
    assert_eq!(root.id(), tree.root_id(), "{name}: the root's identity");
    assert_eq!(root.id().index(), 0, "{name}: the root is element 0");
    assert_eq!(
        root.full_range(),
        TextRange::new(0, tree.text_len()),
        "{name}: the root covers the text"
    );

    // Pre-order walk with an explicit stack, comparing against the shape.
    let mut index = 0u32;
    let elements = tree.element_count();
    // Lookups from the root cost a binary search, a short scan and a
    // descent that passes the siblings on the way down, and each check
    // makes cursors: sample them on large trees to keep the debug build
    // quick (every element of the fixtures is checked).
    let sample = (elements / 2000).max(1);
    let mut nodes = 0usize;
    walk(name, root, shape, 0, &mut index, &mut nodes, sample);
    assert_eq!(
        index, elements,
        "{name}: element_count counts every node and token"
    );

    // descendants() and descendants_with_tokens() are pre-order too.
    for (i, e) in (1u32..).zip(root.descendants_with_tokens()) {
        let id = match &e {
            SyntaxElement::Node(n) => n.id().index(),
            SyntaxElement::Token(t) => t.id().index(),
        };
        assert_eq!(id, i, "{name}: descendants_with_tokens is in pre-order");
    }
    let ds: Vec<u32> = root.descendants().map(|n| n.id().index()).collect();
    assert_eq!(ds.len(), nodes, "{name}: descendants() yields every node");
    assert!(
        ds.windows(2).all(|w| w[0] < w[1]),
        "{name}: descendants() is in pre-order"
    );
    assert_eq!(
        ds.first(),
        Some(&0),
        "{name}: descendants() starts with the node itself"
    );

    // Tokens in text order, linked both ways.
    let tokens: Vec<SyntaxToken> = root.tokens().collect();
    assert!(!tokens.is_empty(), "{name}: a tree has a token");
    assert_eq!(
        root.first_token().as_ref(),
        tokens.first(),
        "{name}: first_token"
    );
    assert_eq!(
        root.last_token().as_ref(),
        tokens.last(),
        "{name}: last_token"
    );
    let mut at = 0u32;
    for (i, t) in tokens.iter().enumerate() {
        assert_eq!(
            t.gap_range().start(),
            at,
            "{name}: {t:?} begins where the token before ended"
        );
        assert_eq!(
            t.gap_range().end(),
            t.text_range().start(),
            "{name}: {t:?}'s gap ends at its text"
        );
        assert_eq!(
            t.full_range(),
            TextRange::new(t.gap_range().start(), t.text_range().end()),
            "{name}: {t:?}'s full range"
        );
        at = t.text_range().end();
        assert_eq!(
            t.next_token().as_ref(),
            tokens.get(i + 1),
            "{name}: next_token of {t:?}"
        );
        assert_eq!(
            t.prev_token().as_ref(),
            i.checked_sub(1).map(|j| &tokens[j]),
            "{name}: prev_token of {t:?}"
        );
        assert_eq!(
            &tree.text()[t.text_range().to_usize()],
            t.text(),
            "{name}: text of {t:?}"
        );
        assert_eq!(
            &tree.text()[t.gap_range().to_usize()],
            t.gap(),
            "{name}: gap of {t:?}"
        );
        // Lookup by offset finds the token whose gap or text holds it. The
        // lookups descend from the root through every child on the way, so
        // a large tree is checked on a sample.
        if !t.id().index().is_multiple_of(sample) {
            continue;
        }
        let probes = [
            t.full_range().start(),
            t.text_range().start(),
            t.full_range().end().saturating_sub(1),
        ];
        for off in probes {
            if t.full_range().contains(off) {
                assert_eq!(
                    root.token_at_offset(off).as_ref(),
                    Some(t),
                    "{name}: token_at_offset({off})"
                );
            }
        }
        if !t.text_range().is_empty() {
            match root.covering_element(t.text_range()) {
                Some(SyntaxElement::Token(c)) => {
                    assert_eq!(&c, t, "{name}: covering_element of {t:?}")
                }
                other => panic!("{name}: covering_element of {t:?} is {other:?}"),
            }
        }
    }
    assert_eq!(at, tree.text_len(), "{name}: the last token ends the text");
    assert_eq!(
        root.token_at_offset(tree.text_len()).as_ref(),
        tokens.last(),
        "{name}: at the end of the text, the last token"
    );
    assert_eq!(
        root.token_at_offset(tree.text_len() + 1),
        None,
        "{name}: past the end, nothing"
    );
}

#[allow(clippy::too_many_arguments)]
fn walk(
    name: &str,
    node: &SyntaxNode,
    shape: Option<&Elem>,
    depth: usize,
    index: &mut u32,
    nodes: &mut usize,
    sample: u32,
) {
    let tree = node.tree();
    let id = node.id();
    assert_eq!(
        id.index(),
        *index,
        "{name}: {node:?}'s identity is its pre-order index"
    );
    *index += 1;
    *nodes += 1;
    assert!(node.kind().is_node(), "{name}: {node:?} has a node kind");
    assert_eq!(
        tree.node_kind(id),
        Some(node.kind()),
        "{name}: node_kind of {node:?}"
    );
    assert_eq!(
        tree.node_full_range(id),
        Some(node.full_range()),
        "{name}: node_full_range of {node:?}"
    );
    assert_eq!(
        tree.node_range(id),
        Some(node.text_range()),
        "{name}: node_range of {node:?}"
    );
    assert_eq!(
        node.ancestors().count(),
        depth + 1,
        "{name}: ancestors of {node:?}"
    );
    let top = node.ancestors().last().expect("the node itself");
    assert!(
        top.parent().is_none(),
        "{name}: the ancestors of {node:?} end at the root"
    );
    assert!(
        node.full_range().contains_range(node.text_range()),
        "{name}: {node:?}'s ranges"
    );
    assert_eq!(
        node.full_range().end(),
        node.text_range().end(),
        "{name}: {node:?}'s ranges end together"
    );
    if id.index().is_multiple_of(sample) {
        let root = top;
        assert_eq!(
            SyntaxNode::find(&root, id).as_ref(),
            Some(node),
            "{name}: find({id:?})"
        );
        if !node.text_range().is_empty() {
            let c = root
                .covering_element(node.text_range())
                .expect("a covering element");
            assert_eq!(
                c.text_range(),
                node.text_range(),
                "{name}: covering_element of {node:?}"
            );
            let is_self_or_below = match &c {
                SyntaxElement::Node(n) => n.ancestors().any(|a| &a == node),
                SyntaxElement::Token(t) => t.ancestors().any(|a| &a == node),
            };
            assert!(
                is_self_or_below,
                "{name}: covering_element of {node:?} is it or below it: {c:?}"
            );
        }
    }

    let children: Vec<SyntaxElement> = node.children_with_tokens().collect();
    if let Some(Elem::Node(kind, cs)) = shape {
        assert_eq!(
            node.kind(),
            *kind,
            "{name}: the kind built at element {}",
            id.index()
        );
        assert_eq!(
            children.len(),
            cs.len(),
            "{name}: the children built under {node:?}"
        );
    }
    assert_eq!(
        node.first_child_or_token().as_ref().map(kind_and_range),
        children.first().map(kind_and_range)
    );
    assert_eq!(
        node.last_child_or_token().as_ref().map(kind_and_range),
        children.last().map(kind_and_range)
    );
    let child_nodes: Vec<SyntaxNode> = node.children().collect();
    assert_eq!(
        child_nodes.len(),
        children.iter().filter(|c| c.as_node().is_some()).count(),
        "{name}: children() of {node:?}"
    );
    assert_eq!(
        node.first_child().as_ref(),
        child_nodes.first(),
        "{name}: first_child of {node:?}"
    );
    let mut at = node.full_range().start();
    for (i, c) in children.iter().enumerate() {
        assert_eq!(
            c.full_range().start(),
            at,
            "{name}: child {i} of {node:?} begins where child {} ended",
            i.wrapping_sub(1)
        );
        at = c.full_range().end();
        assert_eq!(
            c.parent().as_ref(),
            Some(node),
            "{name}: the parent of child {i} of {node:?}"
        );
        let next = children.get(i + 1).map(kind_and_range);
        let prev = i.checked_sub(1).map(|j| kind_and_range(&children[j]));
        match c {
            SyntaxElement::Node(n) => {
                assert_eq!(n.next_sibling_or_token().as_ref().map(kind_and_range), next);
                assert_eq!(n.prev_sibling_or_token().as_ref().map(kind_and_range), prev);
                let next_node = children[i + 1..].iter().find_map(|e| e.as_node().cloned());
                assert_eq!(n.next_sibling(), next_node, "{name}: next_sibling of {n:?}");
                let child_shape = match shape {
                    Some(Elem::Node(_, cs)) => cs.get(i),
                    _ => None,
                };
                walk(name, n, child_shape, depth + 1, index, nodes, sample);
            }
            SyntaxElement::Token(t) => {
                assert_eq!(
                    t.id().index(),
                    *index,
                    "{name}: {t:?}'s identity is its pre-order index"
                );
                *index += 1;
                assert!(t.kind().is_token(), "{name}: {t:?} has a token kind");
                assert_eq!(
                    tree.token_kind(t.id()),
                    Some(t.kind()),
                    "{name}: token_kind of {t:?}"
                );
                assert_eq!(
                    tree.token_range(t.id()),
                    Some(t.text_range()),
                    "{name}: token_range of {t:?}"
                );
                assert_eq!(&t.parent(), node, "{name}: the parent of {t:?}");
                assert_eq!(
                    t.ancestors().count(),
                    depth + 1,
                    "{name}: ancestors of {t:?}"
                );
                assert_eq!(t.next_sibling_or_token().as_ref().map(kind_and_range), next);
                assert_eq!(t.prev_sibling_or_token().as_ref().map(kind_and_range), prev);
                if let Some(Elem::Node(_, cs)) = shape {
                    match cs.get(i) {
                        Some(Elem::Tok { kind, gap, text }) => {
                            assert_eq!(
                                (t.kind(), t.gap(), t.text()),
                                (*kind, gap.as_str(), text.as_str()),
                                "{name}: the token built"
                            );
                        }
                        other => panic!("{name}: {t:?} where the shape has {other:?}"),
                    }
                }
            }
        }
    }
    assert_eq!(
        at,
        node.full_range().end(),
        "{name}: the children of {node:?} end where it ends"
    );
}

fn kind_and_range(e: &SyntaxElement) -> (K, TextRange) {
    (e.kind(), e.full_range())
}

#[test]
fn cursors_agree_on_every_hand_built_tree() {
    for f in fixtures::all() {
        let elem = f.elem();
        check_tree(f.name, &f.root(), Some(&elem));
    }
}

#[test]
fn cursors_agree_on_a_generated_tree() {
    let s = generate(256 * 1024, 11);
    let root = SyntaxNode::new_root(s.build(true));
    check_tree("generated", &root, None);
}

#[test]
fn a_tree_and_its_cursors_can_cross_threads() {
    fn send_sync<T: Send + Sync>(_: &T) {}
    let root = fixtures::statements().root();
    send_sync(&root);
    send_sync(root.tree());
    let token = root.first_token().expect("a token");
    send_sync(&token);
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let r = root.clone();
            std::thread::spawn(move || r.print())
        })
        .collect();
    for h in handles {
        assert_eq!(h.join().expect("thread"), fixtures::STATEMENTS_SRC);
    }
}
