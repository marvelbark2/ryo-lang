//! The memory budget of the plan (task T-FE-01): building a tree costs at
//! most 3 times the source size. Integrator ruling D-27 binds it to the
//! peak of a parse, the parser's working memory included, and to the tree
//! the parse leaves, on typical program text: here, a corpus of the
//! hand-written declarations (`tests/common/decls.rs`) repeated 64 times;
//! the generated file of 2 MiB is in `tests/blackbox/memory.rs`.
//!
//! A parse is driven through the parser core's public API by a grammar-like
//! driver (`tests/common/grammar.rs`) that precedes nodes, abandons
//! speculative markers (leaving abandoned `Start` events in the buffer),
//! probes and rewinds, and must rebuild the expected tree. The bound is
//! asserted for both ways the root comes about: as a wrapper of the first
//! item, which the core built while open, and built while open itself
//! (the first item wrapped in a speculative marker). The figures are
//! the crate's own exact accounting of every buffer the parser and the tree
//! hold, at allocated capacity ([`Parser::finish_with_peak`],
//! [`GreenTree::heap_bytes`]); no allocator is instrumented (the crate
//! forbids `unsafe`, in its tests too).
//!
//! [`Parser::finish_with_peak`]: ryo_syntax::parse::Parser::finish_with_peak

#![forbid(unsafe_code)]

mod common;

use ryo_syntax::parse::Parser;
use ryo_syntax::tree::{GreenBuilder, GreenTree};

use common::Step;
use common::decls::DECLS;
use common::grammar::{self, assert_same_tree};

/// Elements per chunk of a tree, and elements per checkpoint.
const CHUNK: usize = 4096;
const CHECKPOINT_EVERY: usize = 32;

fn elements(steps: &[Step]) -> usize {
    steps.iter().filter(|s| !matches!(s, Step::Finish)).count()
}

fn build(text: &str, steps: &[Step], reserve: bool) -> (GreenTree, usize, usize) {
    let mut b = if reserve {
        GreenBuilder::with_capacity(text.len(), elements(steps))
    } else {
        GreenBuilder::new()
    };
    common::replay(&mut b, text, steps);
    let (peak, finish_peak) = (b.peak_heap_bytes(), b.finish_peak());
    (b.finish(), peak, finish_peak)
}

/// A way of driving a parse: [`grammar::drive`] or
/// [`grammar::drive_first_item_wrapped`].
type Drive = fn(&str, &[grammar::Step]) -> (Parser<grammar::Lexer>, grammar::Stats);

/// The two ways the root comes about, by name.
const DRIVERS: [(&str, Drive); 2] = [
    ("root wraps the first item", grammar::drive),
    ("first item wrapped", grammar::drive_first_item_wrapped),
];

/// Parses `text` with the grammar-like driver; checks the tree against the
/// one `steps` builds and returns it, with the peak of the parse.
fn parse(text: &str, steps: &[Step]) -> (GreenTree, usize, grammar::Stats) {
    parse_with(grammar::drive, text, steps)
}

fn parse_with(drive: Drive, text: &str, steps: &[Step]) -> (GreenTree, usize, grammar::Stats) {
    let (p, stats) = drive(text, &common::grammar_steps(steps));
    let (parse, peak) = p.finish_with_peak();
    assert!(parse.diagnostics.is_empty(), "{:?}", parse.diagnostics);
    assert_same_tree(&parse.tree, &build(text, steps, true).0);
    (parse.tree, peak, stats)
}

fn ratio(bytes: usize, text: &str) -> f64 {
    bytes as f64 / text.len() as f64
}

/// Ruling D-27: the peak of a parse of the corpus, the parser's working
/// memory included, and the tree it leaves are each at most three times
/// the text, however the root comes about.
#[test]
fn a_parse_of_the_corpus_peaks_and_leaves_a_tree_within_three_times_its_text() {
    let (text, steps) = common::corpus(64);
    for (name, drive) in DRIVERS {
        let (tree, peak, stats) = parse_with(drive, &text, &steps);
        let retained = tree.heap_bytes();
        eprintln!(
            "corpus parse ({name}): {} bytes ({stats:?}); peak {peak} bytes = {:.3}x, tree {retained} bytes = {:.3}x",
            text.len(),
            ratio(peak, &text),
            ratio(retained, &text),
        );
        within_budget(peak, retained, stats, &text);
    }
}

/// The bounds of ruling D-27 on a parse of `text`, and that the driver
/// speculated as it should.
fn within_budget(peak: usize, retained: usize, stats: grammar::Stats, text: &str) {
    assert!(
        peak >= retained,
        "the peak ({peak}) covers the tree ({retained})"
    );
    assert!(
        stats.abandoned > 0 && stats.preceded > 0 && stats.probes > 0 && stats.rewinds > 0,
        "the driver speculates: {stats:?}"
    );
    assert!(
        ratio(peak, text) <= 3.0,
        "a parse peaks at {:.3} times its text",
        ratio(peak, text)
    );
    assert!(
        ratio(retained, text) <= 3.0,
        "a parse leaves {:.3} times its text",
        ratio(retained, text)
    );
}

#[test]
fn building_as_it_goes_makes_the_tree_of_a_buffered_parse_at_a_fraction_of_its_peak() {
    // The same parse with every event held until the end, as the core did
    // before it built top-level nodes as they completed.
    let (text, steps) = common::corpus(64);
    let (streamed, peak, _) = parse(&text, &steps);
    let (p, _) = grammar::drive_buffered(&text, &common::grammar_steps(&steps));
    let (buffered, buffered_peak) = p.finish_with_peak();
    assert_same_tree(&buffered.tree, &streamed);
    eprintln!(
        "corpus parse with every event buffered: peak {buffered_peak} bytes = {:.3}x (built as it goes: {:.3}x)",
        ratio(buffered_peak, &text),
        ratio(peak, &text)
    );
    assert!(buffered_peak > 2 * peak);
}

#[test]
fn a_tree_of_the_corpus_is_its_text_and_four_bytes_per_element() {
    let (text, steps) = common::corpus(64);
    let (tree, peak, finish_peak) = build(&text, &steps, true);
    let retained = tree.heap_bytes();
    let e = elements(&steps);
    eprintln!(
        "corpus: {} bytes, {e} elements ({:.2} bytes per element); retained {retained} bytes = {:.3}x; \
         peak while building {:.3}x, bound on the peak of finishing {:.3}x",
        text.len(),
        text.len() as f64 / e as f64,
        ratio(retained, &text),
        ratio(peak, &text),
        ratio(finish_peak, &text),
    );
    assert!(ratio(retained, &text) <= 3.0);
    assert!(ratio(peak, &text) <= 3.0);
    assert!(
        finish_peak >= retained,
        "the bound on finishing ({finish_peak}) covers the tree ({retained})"
    );
    assert!(ratio(finish_peak, &text) <= 3.0);
    // Exact accounting: text, 4 bytes per element, a checkpoint per 32
    // elements of each chunk, two boxed slices per chunk in the chunk
    // table, and a constant header; no side tables for this corpus.
    let chunks = e.div_ceil(CHUNK);
    let checkpoints =
        (e / CHUNK) * (CHUNK / CHECKPOINT_EVERY) + (e % CHUNK).div_ceil(CHECKPOINT_EVERY);
    let table = chunks * 2 * std::mem::size_of::<Box<[u32]>>();
    let header = retained - text.len() - 4 * e - 4 * checkpoints - table;
    assert!(header < 256, "header {header}");
    assert_eq!(tree.element_count() as usize, e);
}

#[test]
fn building_without_reserved_room_is_reported() {
    let (text, steps) = common::corpus(64);
    let (tree, peak, finish_peak) = build(&text, &steps, false);
    eprintln!(
        "unreserved: retained {:.3}x, peak while growing {:.3}x, bound on the peak of finishing {:.3}x",
        ratio(tree.heap_bytes(), &text),
        ratio(peak, &text),
        ratio(finish_peak, &text)
    );
    // Growing in chunks and shrinking the last keeps the retained size.
    assert!(ratio(tree.heap_bytes(), &text) <= 3.0);
    assert!(peak >= tree.heap_bytes());
}

/// Single declarations are not the measure of D-27 (the fixed costs of a
/// tree and a parser dominate a few dozen bytes); their figures are printed
/// as the headroom left.
#[test]
fn single_declarations_are_reported() {
    for d in &DECLS {
        let shape = format!("PROGRAM[{} EOF]", d.shape);
        let steps = common::steps(d.text, &shape);
        let (tree, peak, _) = parse(d.text, &steps);
        let e = elements(&steps);
        // Without the fixed costs: the header, the chunk table, and the
        // room of the first chunk.
        let variable = d.text.len() + 4 * e + 4 * e.div_ceil(CHECKPOINT_EVERY);
        eprintln!(
            "{:>9}: {:>3} bytes, {:>3} elements: parse peak {peak} bytes = {:.2}x, tree {:.2}x, {:.2}x without fixed costs",
            d.name,
            d.text.len(),
            e,
            ratio(peak, d.text),
            ratio(tree.heap_bytes(), d.text),
            ratio(variable, d.text)
        );
        assert!(tree.heap_bytes() > variable);
        assert!(peak >= tree.heap_bytes());
    }
}

/// Dense text: one-character names, every call a node. Out of the scope of
/// D-27, over budget by construction (about `1 + 4.125 × elements ÷ bytes`
/// times the text); reported, and checked only against that formula.
#[test]
fn a_parse_of_dense_text_is_reported_not_bounded() {
    let line = "f(a,b)\n";
    let shape_line = "POSTFIX[LOWER CALL_ARGS[L_PAREN LOWER COMMA LOWER R_PAREN]] NEWLINE ";
    let text = line.repeat(1000);
    let shape = format!("PROGRAM[{}EOF]", shape_line.repeat(1000));
    let steps = common::steps(&text, &shape);
    let (tree, peak, _) = parse(&text, &steps);
    let r = ratio(tree.heap_bytes(), &text);
    let predicted = 1.0 + 4.125 * elements(&steps) as f64 / text.len() as f64;
    eprintln!(
        "dense: tree {r:.3}x (predicted {predicted:.3}x), parse peak {:.3}x; not asserted against 3",
        ratio(peak, &text)
    );
    assert!((r - predicted).abs() < 0.05, "{r} vs {predicted}");
}
