//! Invariants of the green tree and the red cursors (task T-FE-01): tiling
//! and printing, the escape paths of the encoding, stable identity, parent
//! pointers and offsets, and trivia.

#![forbid(unsafe_code)]

mod common;

use std::collections::HashSet;

use ryo_base::TextRange;
use ryo_syntax::SyntaxKind;
use ryo_syntax::tree::{
    GreenBuilder, GreenTree, NodeId, SyntaxElement, SyntaxNode, SyntaxToken, TriviaKind, WalkEvent,
    is_trivia,
};

use common::decls::{DECLS, all_in_one};

fn all_trees() -> Vec<SyntaxNode> {
    let mut out: Vec<_> = DECLS
        .iter()
        .map(|d| common::root(d.text, &format!("PROGRAM[{} EOF]", d.shape)))
        .collect();
    let (text, shape) = all_in_one();
    out.push(common::root(&text, &shape));
    out
}

/// Token lengths and gaps tile the text exactly, from offset 0 to the end
/// of `EOF`, and every subtree prints its own full range.
fn check_tiling(root: &SyntaxNode) {
    let text = root.tree().text();
    let mut at = 0u32;
    let mut last = None;
    for t in root.tokens() {
        assert_eq!(
            t.gap_range().start(),
            at,
            "{t:?}: gap begins where the previous token ended"
        );
        assert_eq!(t.gap_range().end(), t.text_range().start());
        assert!(is_trivia(t.gap()), "{t:?}: the gap is trivia");
        assert_eq!(t.text(), &text[t.text_range().to_usize()]);
        at = t.text_range().end();
        last = Some(t);
    }
    let last = last.expect("tokens");
    assert_eq!(last.kind(), SyntaxKind::EOF, "the last token is EOF");
    assert_eq!(
        at as usize,
        text.len(),
        "the tokens reach the end of the text"
    );
    for n in root.descendants() {
        assert_eq!(n.print(), n.full_text(), "{n:?} prints its full range");
        let first = n.first_token();
        let full = n.full_range();
        match first {
            Some(f) => {
                assert_eq!(full.start(), f.full_range().start());
                assert_eq!(n.text_range().start(), f.text_range().start());
                assert_eq!(full.end(), n.last_token().expect("last").text_range().end());
            }
            None => assert!(full.is_empty()),
        }
    }
}

#[test]
fn tokens_and_gaps_tile_the_text() {
    for root in all_trees() {
        check_tiling(&root);
    }
}

/// Parents, siblings, offsets and the token walk agree with each other.
fn check_cursors(root: &SyntaxNode) {
    for n in root.descendants() {
        let mut at = n.full_range().start();
        let children: Vec<_> = n.children_with_tokens().collect();
        for (i, c) in children.iter().enumerate() {
            assert_eq!(c.parent().as_ref(), Some(&n), "{c:?}: parent");
            assert_eq!(c.full_range().start(), at, "{c:?}: children are contiguous");
            at = c.full_range().end();
            let next = match c {
                SyntaxElement::Node(x) => x.next_sibling_or_token(),
                SyntaxElement::Token(x) => x.next_sibling_or_token(),
            };
            assert_eq!(next.as_ref(), children.get(i + 1), "next sibling of {c:?}");
            let prev = match c {
                SyntaxElement::Node(x) => x.prev_sibling_or_token(),
                SyntaxElement::Token(x) => x.prev_sibling_or_token(),
            };
            let want_prev = i.checked_sub(1).map(|j| &children[j]);
            assert_eq!(prev.as_ref(), want_prev, "previous sibling of {c:?}");
            // The cursors found by seeking carry the same positions and
            // parents as the ones the iterator made.
            if let (Some(p), Some(w)) = (&prev, want_prev) {
                assert_eq!(p.full_range(), w.full_range(), "previous of {c:?}");
                assert_eq!(p.parent(), w.parent());
            }
            if let SyntaxElement::Node(x) = c {
                let want = children[i + 1..].iter().find_map(SyntaxElement::as_node);
                let got = x.next_sibling();
                assert_eq!(got.as_ref(), want, "next sibling node of {c:?}");
                if let (Some(g), Some(w)) = (&got, want) {
                    assert_eq!(g.full_range(), w.full_range());
                }
            }
        }
        let tokens: Vec<SyntaxToken> = n.tokens().collect();
        for (got, want) in [
            (n.first_token(), tokens.first()),
            (n.last_token(), tokens.last()),
        ] {
            assert_eq!(got.as_ref(), want, "{n:?}: first and last token");
            if let (Some(g), Some(w)) = (&got, want) {
                assert_eq!(g.full_range(), w.full_range());
                let chain = |t: &SyntaxToken| -> Vec<_> {
                    t.ancestors().map(|a| (a.id(), a.full_range())).collect()
                };
                assert_eq!(chain(g), chain(w), "{n:?}: the token's parents");
            }
        }
        assert_eq!(at, n.full_range().end(), "{n:?}: children cover the node");
        assert_eq!(n.ancestors().last().as_ref(), Some(root));
    }
    let tokens: Vec<SyntaxToken> = root.tokens().collect();
    for w in tokens.windows(2) {
        assert_eq!(w[0].next_token().as_ref(), Some(&w[1]));
        assert_eq!(w[1].prev_token().as_ref(), Some(&w[0]));
    }
    assert!(tokens[0].prev_token().is_none());
    assert!(tokens.last().expect("tokens").next_token().is_none());
    for offset in 0..root.tree().text_len() {
        let t = root.token_at_offset(offset).expect("a token");
        assert!(t.full_range().contains(offset), "{offset} in {t:?}");
    }
    let end = root.tree().text_len();
    assert_eq!(
        root.token_at_offset(end).map(|t| t.kind()),
        Some(SyntaxKind::EOF)
    );
}

#[test]
fn cursors_agree_with_each_other() {
    for root in all_trees() {
        check_cursors(&root);
    }
}

/// The walk without cursors gives, from every node, exactly what the
/// cursors give: each node entered with its full range's start and left
/// with its end, each token with its gap and text.
fn check_preorder(root: &SyntaxNode) {
    fn expect(n: &SyntaxNode, out: &mut Vec<WalkEvent>) {
        out.push(WalkEvent::Enter {
            id: n.id(),
            kind: n.kind(),
            offset: n.full_range().start(),
        });
        for c in n.children_with_tokens() {
            match c {
                SyntaxElement::Node(x) => expect(&x, out),
                SyntaxElement::Token(t) => out.push(WalkEvent::Token {
                    id: t.id(),
                    kind: t.kind(),
                    gap: t.gap_range(),
                    range: t.text_range(),
                }),
            }
        }
        out.push(WalkEvent::Leave {
            id: n.id(),
            kind: n.kind(),
            end: n.full_range().end(),
        });
    }
    for n in root.descendants() {
        let mut want = Vec::new();
        expect(&n, &mut want);
        let got: Vec<WalkEvent> = n.preorder().collect();
        assert_eq!(got, want, "{n:?}: the walk without cursors");
    }
}

#[test]
fn the_walk_without_cursors_agrees_with_the_cursors() {
    for root in all_trees() {
        check_preorder(&root);
    }
    let (text, steps) = common::corpus(4);
    let mut b = GreenBuilder::new();
    common::replay(&mut b, &text, &steps);
    check_preorder(&SyntaxNode::new_root(b.finish()));
}

#[test]
fn identity_is_stable_and_queries_by_id_agree_with_cursors() {
    let (text, shape) = all_in_one();
    let a = common::root(&text, &shape);
    let b = common::root(&text, &shape);
    let na: Vec<_> = a.descendants().collect();
    let nb: Vec<_> = b.descendants().collect();
    assert_eq!(na.len(), nb.len());
    for (x, y) in na.iter().zip(&nb) {
        assert_eq!(
            (x.id(), x.kind(), x.full_range()),
            (y.id(), y.kind(), y.full_range())
        );
        assert_ne!(x, y, "nodes of different trees are not equal");
    }
    let tree = a.tree();
    let mut seen = HashSet::new();
    for n in &na {
        let id = n.id();
        assert_eq!(tree.node_kind(id), Some(n.kind()));
        assert_eq!(tree.node_full_range(id), Some(n.full_range()));
        assert_eq!(tree.node_range(id), Some(n.text_range()));
        let found = SyntaxNode::find(&a, id).expect("found by id");
        assert_eq!(&found, n);
        assert_eq!(found.parent(), n.parent());
        assert!(seen.insert(n.clone()), "hashing tells nodes apart");
        // The same node reached another way is equal, and hashes alike.
        if let Some(c) = n.first_child() {
            assert_eq!(c.parent().as_ref(), Some(n));
            assert!(seen.contains(&c.parent().expect("parent")));
        }
    }
    for t in a.tokens() {
        assert_eq!(tree.token_kind(t.id()), Some(t.kind()));
        assert_eq!(tree.token_range(t.id()), Some(t.text_range()));
    }
    assert_eq!(a.id(), tree.root_id());
    assert_eq!(a.id(), NodeId::clone(&b.id()));
}

#[test]
fn trees_are_shared_and_thread_safe() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<GreenTree>();
    assert_send_sync::<SyntaxNode>();
    assert_send_sync::<SyntaxToken>();
    let d = &DECLS[2];
    let root = common::root(d.text, &format!("PROGRAM[{} EOF]", d.shape));
    let tree = root.tree().clone();
    let handle = std::thread::spawn(move || SyntaxNode::new_root(tree).print());
    assert_eq!(handle.join().expect("thread"), d.text);
    assert!(
        root.tree()
            .ptr_eq(&root.first_child().expect("child").tree().clone())
    );
}

/// Checks `token_at_offset` from every node at every offset of its full
/// range (and just outside it) against a scan of the node's tokens, and
/// `find` from every node for every node of the tree: the cursors returned
/// must be the ones the plain iterators reach, with the same parent chain
/// and offsets.
fn check_lookups(root: &SyntaxNode) {
    fn chain(t: &SyntaxToken) -> Vec<(NodeId, TextRange)> {
        t.parent()
            .ancestors()
            .map(|n| (n.id(), n.full_range()))
            .collect()
    }
    let all: Vec<SyntaxNode> = root.descendants().collect();
    for n in &all {
        let full = n.full_range();
        let tokens: Vec<SyntaxToken> = n.tokens().collect();
        let mut next = 0;
        for off in full.start()..=full.end() {
            while next < tokens.len() && tokens[next].full_range().end() <= off {
                next += 1;
            }
            let want = tokens.get(next).or(tokens.last());
            let got = n.token_at_offset(off);
            assert_eq!(got.as_ref(), want, "{n:?}: token_at_offset({off})");
            if let (Some(g), Some(w)) = (&got, want) {
                assert_eq!(g.full_range(), w.full_range(), "{n:?} at {off}");
                assert_eq!(chain(g), chain(w), "{n:?} at {off}: parents");
            }
        }
        assert_eq!(n.token_at_offset(full.end() + 1), None);
        if full.start() > 0 {
            assert_eq!(n.token_at_offset(full.start() - 1), None);
        }
    }
    for n in all.iter().take(64) {
        let (start, end) = (
            n.id().index(),
            n.id().index() + n.descendants_with_tokens().count() as u32,
        );
        for m in &all {
            let found = SyntaxNode::find(n, m.id());
            if (start..=end).contains(&m.id().index()) && m.ancestors().any(|a| &a == n) {
                let found = found.expect("a node of the subtree is found");
                assert_eq!(&found, m);
                assert_eq!(found.full_range(), m.full_range());
                assert_eq!(found.parent(), m.parent());
            } else {
                assert_eq!(found, None, "{m:?} is not under {n:?}");
            }
        }
    }
}

#[test]
fn lookups_by_offset_and_by_id_agree_with_the_iterators() {
    for root in all_trees() {
        check_lookups(&root);
    }
    // Many checkpoints, from the root and from every node.
    let (text, steps) = common::corpus(4);
    let mut b = GreenBuilder::new();
    common::replay(&mut b, &text, &steps);
    check_lookups(&SyntaxNode::new_root(b.finish()));
}

#[test]
fn escaped_lengths_round_trip() {
    // A token text over 4095 bytes, a gap over 2047 bytes, and both at once.
    let long_string = format!("\"{}\"", "x".repeat(5000));
    let long_gap = format!("// {}\n", "c".repeat(3000));
    let mut b = GreenBuilder::new();
    b.start_node(SyntaxKind::PROGRAM);
    b.token(SyntaxKind::STRING, "", &long_string);
    b.token(SyntaxKind::LOWER, &long_gap, "a");
    b.token(SyntaxKind::STRING, &long_gap, &long_string);
    b.token(SyntaxKind::LOWER, " ", "b");
    b.token(SyntaxKind::EOF, &long_gap, "");
    b.finish_node();
    let tree = b.finish();
    let root = SyntaxNode::new_root(tree);
    let toks: Vec<_> = root.tokens().collect();
    assert_eq!(toks[0].text(), long_string);
    assert_eq!(toks[1].gap(), long_gap);
    assert_eq!(toks[1].text(), "a");
    assert_eq!(
        (toks[2].gap(), toks[2].text()),
        (long_gap.as_str(), long_string.as_str())
    );
    assert_eq!(
        toks[3].text_range(),
        TextRange::at((long_string.len() * 2 + long_gap.len() * 2 + 2) as u32, 1)
    );
    assert_eq!(toks[4].gap(), long_gap);
    check_tiling(&root);
    check_lookups(&root);
    check_preorder(&root);
    check_cursors(&root);
}

#[test]
fn a_subtree_of_more_than_two_to_the_23_elements_round_trips() {
    let n = (1u32 << 23) + 5;
    let mut b = GreenBuilder::with_capacity(n as usize + 16, n as usize + 16);
    b.start_node(SyntaxKind::PROGRAM);
    b.start_node(SyntaxKind::LIST_LIT);
    for _ in 0..n {
        b.token(SyntaxKind::LOWER, "", "a");
    }
    b.finish_node();
    b.token(SyntaxKind::UPPER, " ", "Z");
    b.token(SyntaxKind::EOF, "\n", "");
    b.finish_node();
    let tree = b.finish();
    assert_eq!(tree.element_count(), n + 4);
    let root = SyntaxNode::new_root(tree.clone());
    let children: Vec<_> = root.children_with_tokens().collect();
    assert_eq!(children.len(), 3);
    let big = children[0].as_node().expect("the list");
    assert_eq!(big.full_range(), TextRange::new(0, n));
    assert_eq!(tree.node_full_range(big.id()), Some(TextRange::new(0, n)));
    let z = children[1].as_token().expect("Z");
    assert_eq!((z.text(), z.text_range()), ("Z", TextRange::at(n + 1, 1)));
    assert_eq!(
        root.token_at_offset(n + 1).map(|t| t.kind()),
        Some(SyntaxKind::UPPER)
    );
    assert_eq!(
        root.token_at_offset(n - 1).map(|t| t.text_range()),
        Some(TextRange::at(n - 1, 1))
    );
    assert_eq!(SyntaxNode::find(&root, big.id()).as_ref(), Some(big));
    // Cursors found by seeking skip the big subtree by its size.
    assert_eq!(big.next_sibling(), None);
    let z_prev = z.prev_sibling_or_token().expect("the list before Z");
    assert_eq!(z_prev.as_node(), Some(big));
    assert_eq!(z_prev.full_range(), TextRange::new(0, n));
    assert_eq!(
        big.last_token().map(|t| t.text_range()),
        Some(TextRange::at(n - 1, 1))
    );
    // The walk without cursors leaves the list where Z's gap begins.
    let leave = root
        .preorder()
        .find(|e| matches!(e, WalkEvent::Leave { id, .. } if *id == big.id()));
    assert_eq!(
        leave,
        Some(WalkEvent::Leave {
            id: big.id(),
            kind: SyntaxKind::LIST_LIT,
            end: n
        })
    );
}

#[test]
fn trivia_splits_into_trailing_and_leading() {
    let text = "use a // one\n\n// two\n   use b\n";
    let shape = "PROGRAM[ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER]]] NEWLINE ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER]]] NEWLINE EOF]";
    let root = common::root(text, shape);
    let toks: Vec<_> = root.tokens().collect();
    let a = &toks[1];
    assert_eq!(a.text(), "a");
    // The comment on `a`'s line trails `a` (it is the NEWLINE's gap).
    assert_eq!(a.trailing_trivia().text(), " // one");
    let kinds: Vec<_> = a.trailing_trivia().pieces().map(|p| p.kind).collect();
    assert_eq!(kinds, [TriviaKind::Whitespace, TriviaKind::Comment]);
    // The second `use` leads with the blank line, the comment and the indent.
    let use_b = &toks[3];
    assert_eq!(use_b.kind(), SyntaxKind::USE_KW);
    assert_eq!(use_b.gap(), "\n// two\n   ");
    let leading: Vec<_> = use_b
        .leading_trivia()
        .map(|p| (p.kind, &text[p.range.to_usize()]))
        .collect();
    assert_eq!(
        leading,
        [
            (TriviaKind::LineEnd, "\n"),
            (TriviaKind::Comment, "// two"),
            (TriviaKind::LineEnd, "\n"),
            (TriviaKind::Whitespace, "   "),
        ]
    );
    // The first token has no token before it: its whole gap leads it.
    assert_eq!(toks[0].leading_trivia().count(), 0);
    // The last token's trailing trivia is EOF's gap up to a line end.
    let eof = toks.last().expect("eof");
    assert_eq!(eof.kind(), SyntaxKind::EOF);
    assert_eq!(eof.trailing_trivia().text(), "");
    // After a NEWLINE, whose text is the line terminator, the next gap
    // begins a line: nothing trails the NEWLINE, and a comment on a line of
    // its own leads the next token.
    let text = "use a\n// about b\r\nuse b // same line\n";
    let root = common::root(text, shape);
    let toks: Vec<_> = root.tokens().collect();
    let newline = &toks[2];
    assert_eq!(newline.kind(), SyntaxKind::NEWLINE);
    assert_eq!(newline.trailing_trivia().text(), "");
    assert_eq!(
        newline.trailing_trivia().range(),
        TextRange::empty(toks[3].gap_range().start())
    );
    let leading: Vec<_> = toks[3]
        .leading_trivia()
        .map(|p| (p.kind, &text[p.range.to_usize()]))
        .collect();
    assert_eq!(
        leading,
        [
            (TriviaKind::Comment, "// about b"),
            (TriviaKind::LineEnd, "\r\n")
        ]
    );
    assert_eq!(toks[4].trailing_trivia().text(), " // same line");
    assert_eq!(toks[5].leading_trivia().count(), 0);
    assert!(is_trivia("  \t// x\r\n\n"));
    assert!(!is_trivia("\r"));
    assert!(!is_trivia("x"));
}

#[test]
fn debug_dump_lists_the_tree() {
    let text = "use a.b\n";
    let root = common::root(
        text,
        "PROGRAM[ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER DOT LOWER]]] NEWLINE EOF]",
    );
    let want = "PROGRAM@0..8\n  ITEM@0..7\n    USE_DECL@0..7\n      USE_KW@0..3 \"use\"\n      MODULE_PATH@4..7\n        \
                LOWER@4..5 \"a\"\n        DOT@5..6 \".\"\n        LOWER@6..7 \"b\"\n  NEWLINE@7..8 \"\\n\"\n  EOF@8..8 \"\"\n";
    assert_eq!(root.debug_dump(), want);
    assert_eq!(format!("{root:?}"), "PROGRAM@0..8");
    assert_eq!(root.to_string(), text);
    let cover = root.covering_element(TextRange::new(4, 7)).expect("cover");
    assert_eq!(cover.kind(), SyntaxKind::MODULE_PATH);
    let cover = root.covering_element(TextRange::new(5, 6)).expect("cover");
    assert_eq!(cover.kind(), SyntaxKind::DOT);
}

#[test]
#[should_panic(expected = "not trivia")]
fn a_gap_must_be_trivia() {
    let mut b = GreenBuilder::new();
    b.start_node(SyntaxKind::PROGRAM);
    b.token(SyntaxKind::LOWER, " x ", "a");
}

#[test]
#[should_panic(expected = "must read")]
fn fixed_text_is_checked() {
    let mut b = GreenBuilder::new();
    b.start_node(SyntaxKind::PROGRAM);
    b.token(SyntaxKind::FN_KW, "", "fun");
}

#[test]
#[should_panic(expected = "outside any node")]
fn tokens_belong_to_a_node() {
    GreenBuilder::new().token(SyntaxKind::LOWER, "", "a");
}

#[test]
#[should_panic(expected = "open node")]
fn finishing_needs_closed_nodes() {
    let mut b = GreenBuilder::new();
    b.start_node(SyntaxKind::PROGRAM);
    let _ = b.finish();
}

#[test]
#[should_panic(expected = "already has its root")]
fn one_root_only() {
    let mut b = GreenBuilder::new();
    b.start_node(SyntaxKind::PROGRAM);
    b.finish_node();
    b.start_node(SyntaxKind::PROGRAM);
}

#[test]
#[should_panic(expected = "not a node kind")]
fn nodes_have_node_kinds() {
    GreenBuilder::new().start_node(SyntaxKind::DECLARATION);
}

/// Cursors made deep in a tree are dropped without recursion. A sum of a
/// million terms is a left-nested chain a million nodes deep, and a chain of
/// `??` a right-nested one; a cursor made at the bottom of either holds a
/// million parents, which must be released in a loop: on a thread with a
/// 2 MiB stack (the default of a spawned thread) a recursive release
/// overflows the stack after some thousands of levels.
#[test]
fn cursors_deep_in_a_tree_are_dropped_without_recursion() {
    use SyntaxKind as K;
    const DEPTH: usize = 1_000_000;
    let mut b = GreenBuilder::new();
    b.start_node(K::PROGRAM);
    // a+a+…+a, left-nested: the first `a` is at the bottom.
    for _ in 0..DEPTH {
        b.start_node(K::ADDITIVE);
    }
    b.token(K::LOWER, "", "a");
    for _ in 0..DEPTH {
        b.token(K::PLUS, "", "+");
        b.token(K::LOWER, "", "a");
        b.finish_node();
    }
    b.token(K::NEWLINE, "", "\n");
    // a??a??…??a, right-nested: the last `a` is at the bottom.
    for _ in 0..DEPTH {
        b.start_node(K::COALESCE);
        b.token(K::LOWER, "", "a");
        b.token(K::QUESTION_QUESTION, "", "??");
    }
    b.token(K::LOWER, "", "a");
    for _ in 0..DEPTH {
        b.finish_node();
    }
    b.token(K::EOF, "", "");
    b.finish_node();
    let tree = b.finish();

    let worker = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let root = SyntaxNode::new_root(tree);
            let first = root.first_token().expect("the first a");
            assert_eq!(
                (first.kind(), first.text_range()),
                (K::LOWER, TextRange::at(0, 1))
            );
            assert_eq!(first.ancestors().count(), DEPTH + 1);
            let bottom = first.parent();
            drop(first);
            let plus = root.token_at_offset(1).expect("the first +");
            assert_eq!(plus.kind(), K::PLUS);
            assert_eq!(plus.parent(), bottom);
            drop(plus);
            let found = SyntaxNode::find(&root, bottom.id()).expect("the bottom node");
            assert_eq!(found, bottom);
            drop((found, bottom));
            let top = root
                .children()
                .find(|n| n.kind() == K::COALESCE)
                .expect("the ?? chain");
            let last = top.last_token().expect("the last a");
            assert_eq!(last.kind(), K::LOWER);
            assert_eq!(last.ancestors().count(), DEPTH + 1);
            assert_eq!(last.text_range().end(), root.tree().text_len());
            drop((last, top));
        })
        .expect("a thread");
    worker
        .join()
        .expect("the deep cursors were made and dropped");
}
