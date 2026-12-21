//! A tree costs at most three times its source (plan T-FE-01, Bench:
//! "building a tree costs at most 3× the source in memory"; brief: "Memory
//! budget: ≤ 3× source size").
//!
//! Integrator ruling D-27 says what the budget binds: the peak of building
//! a tree from source, the parser's working memory included (events,
//! markers, abandoned markers, stacks, the builder), and the tree left
//! afterwards, both on typical program text: the generated file of 2 MiB
//! here (the declaration, type, statement, match and component fixtures
//! repeated, with functions of generated expressions between them) and the
//! hand-written corpus of `tests/memory.rs`. Densely written text is out of
//! its scope; its figure is reported, not asserted.
//!
//! The parse is driven through the parser core's public API by a
//! grammar-like driver (`tests/common/grammar.rs`) that precedes nodes,
//! abandons speculative markers, probes and rewinds, and must rebuild the
//! generated tree element for element, once with the root made as a
//! wrapper of the first item (which the core built while open) and once
//! with the root built while open itself. The figures are the crate's own
//! accounting of every buffer the parser and the tree hold, at allocated
//! capacity ([`Parser::finish_with_peak`], [`GreenTree::heap_bytes`], the
//! builder's peaks): a counting global allocator needs `unsafe`, which this
//! crate forbids in its tests too (`cargo xtask unsafe-audit`). The
//! accounting is checked for plausibility against what any tree must hold
//! (its text).
//!
//! [`Parser::finish_with_peak`]: ryo_syntax::parse::Parser::finish_with_peak
//! [`GreenTree::heap_bytes`]: ryo_syntax::tree::GreenTree::heap_bytes

use ryo_syntax::parse::Parser;
use ryo_syntax::tree::GreenBuilder;

use super::generate::{Step, Stream, generate, generate_dense};
use super::grammar::{self, assert_same_tree};

const SIZE: usize = 2 * 1024 * 1024;
const BUDGET: f64 = 3.0;

fn ratio(bytes: usize, text: usize) -> f64 {
    bytes as f64 / text as f64
}

fn corpus() -> Stream {
    generate(SIZE, 2024)
}

/// The steps of `s` in the form the grammar-like driver reads.
fn grammar_steps(s: &Stream) -> Vec<grammar::Step> {
    s.steps
        .iter()
        .map(|step| match *step {
            Step::Start(k) => grammar::Step::Start(k),
            Step::Finish => grammar::Step::Finish,
            Step::Tok(k, gap, len) => grammar::Step::Tok(k, gap, len),
        })
        .collect()
}

#[test]
fn the_tree_a_build_leaves_holds_at_most_three_times_its_source() {
    let s = corpus();
    let text = s.text.len();
    assert!(text >= SIZE);
    for reserve in [true, false] {
        let tree = s.build(reserve);
        let held = tree.heap_bytes();
        assert!(
            held >= text,
            "a tree holds at least its text: {held} < {text}"
        );
        let r = ratio(held, text);
        eprintln!(
            "memory: {text} bytes of text, {} elements, {held} bytes held = {r:.3}x the text, {:.2} bytes per element (room reserved: {reserve})",
            tree.element_count(),
            (held - text) as f64 / f64::from(tree.element_count()),
        );
        assert!(
            r <= BUDGET,
            "the tree holds {r:.3} times its text (reserved: {reserve})"
        );
    }
}

#[test]
fn building_with_room_reserved_peaks_within_the_budget() {
    let s = corpus();
    let text = s.text.len();
    let mut b = GreenBuilder::with_capacity(text, s.elements());
    s.feed(&mut b);
    let peak = b.peak_heap_bytes();
    let finishing = b.finish_peak();
    let tree = b.finish();
    eprintln!(
        "memory: reserved build peak {:.3}x, while finishing {:.3}x, tree {:.3}x",
        ratio(peak, text),
        ratio(finishing, text),
        ratio(tree.heap_bytes(), text)
    );
    // Finishing also allocates the tree's shared header, which the
    // builder's figure leaves out (a few dozen bytes); take the larger.
    let peak = finishing.max(tree.heap_bytes());
    assert!(
        ratio(peak, text) <= BUDGET,
        "a reserved build peaks at {:.3}x",
        ratio(peak, text)
    );
}

#[test]
fn building_without_reserving_room_is_reported() {
    // A builder that grows as it goes: the text it collects grows like a
    // `String`, so the figure is printed, not asserted; D-27 binds the
    // parse, whose text is copied once at the end.
    let s = corpus();
    let text = s.text.len();
    let mut b = GreenBuilder::new();
    s.feed(&mut b);
    eprintln!(
        "memory: growing build peak {:.3}x, while finishing {:.3}x",
        ratio(b.peak_heap_bytes(), text),
        ratio(b.finish_peak(), text)
    );
    let tree = b.finish();
    assert!(ratio(tree.heap_bytes(), text) <= BUDGET);
}

/// Ruling D-27: the peak of a parse of the generated 2 MiB file, the
/// parser's working memory included, and the tree it leaves are each at
/// most three times the text, however the root comes about.
#[test]
fn a_parse_of_typical_text_peaks_and_leaves_a_tree_within_three_times_its_source() {
    let s = corpus();
    let text = s.text.len();
    let steps = grammar_steps(&s);
    let drivers: [(&str, Drive); 2] = [
        ("root wraps the first item", grammar::drive),
        ("first item wrapped", grammar::drive_first_item_wrapped),
    ];
    for (name, drive) in drivers {
        let (p, stats) = drive(&s.text, &steps);
        let (parse, peak) = p.finish_with_peak();
        assert_same_tree(&parse.tree, &s.build(true));
        assert!(parse.diagnostics.is_empty());
        let retained = parse.tree.heap_bytes();
        assert!(
            peak >= retained && retained >= text,
            "the peak ({peak}) covers the tree ({retained}), which holds its text ({text})"
        );
        let (r_peak, r_tree) = (ratio(peak, text), ratio(retained, text));
        eprintln!(
            "memory: parse of {text} bytes ({name}; {stats:?}): peak {peak} bytes = {r_peak:.3}x, tree {retained} bytes = {r_tree:.3}x"
        );
        assert!(
            r_peak <= BUDGET,
            "a parse peaks at {r_peak:.3} times its text ({name})"
        );
        assert!(
            r_tree <= BUDGET,
            "a parse leaves {r_tree:.3} times its text ({name})"
        );
    }
}

/// A way of driving a parse.
type Drive = fn(&str, &[grammar::Step]) -> (Parser<grammar::Lexer>, grammar::Stats);

#[test]
fn a_parse_with_every_event_buffered_is_reported() {
    // The parse as the core ran it before building as it goes: every event
    // held until the end. Same tree; the peak is printed for comparison.
    let s = corpus();
    let text = s.text.len();
    let (p, _) = grammar::drive_buffered(&s.text, &grammar_steps(&s));
    let (parse, peak) = p.finish_with_peak();
    assert_same_tree(&parse.tree, &s.build(true));
    eprintln!(
        "memory: parse with every event buffered: peak {peak} bytes = {:.3}x",
        ratio(peak, text)
    );
    assert!(ratio(peak, text) > BUDGET);
}

/// Densely written text (no spaces around operators, no indentation) is
/// out of the scope of D-27. A lossless tree holds the text and one 4-byte
/// word per element (plus a checkpoint per 32), about
/// `1 + 4.125 × elements ÷ bytes` times the text: within 3 times only while
/// the text averages at least about 2.06 bytes per element. Dense text has
/// shorter tokens and empty gaps, so it costs more by construction; the
/// figures are printed, and only checked against that formula.
#[test]
fn a_parse_of_dense_text_is_reported_not_bounded() {
    let s = generate_dense(SIZE / 4, 13);
    let text = s.text.len();
    let steps = grammar_steps(&s);
    let (p, _) = grammar::drive(&s.text, &steps);
    let (parse, peak) = p.finish_with_peak();
    assert_same_tree(&parse.tree, &s.build(true));
    let elements = f64::from(parse.tree.element_count());
    let retained = parse.tree.heap_bytes();
    let predicted = 1.0 + 4.125 * elements / text as f64;
    eprintln!(
        "memory: dense text, {:.2} bytes per element: tree {:.3}x (predicted {predicted:.3}x), parse peak {:.3}x; not asserted against {BUDGET} (out of the scope of D-27: dense text needs more than {BUDGET}x by the formula)",
        text as f64 / elements,
        ratio(retained, text),
        ratio(peak, text)
    );
    assert!(
        (ratio(retained, text) - predicted).abs() < 0.02,
        "the tree of dense text follows the formula"
    );
}
