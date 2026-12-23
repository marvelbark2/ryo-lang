//! The text form of values that the example does not have: two that differ
//! print two texts, and none of them forges a line of another.

use std::fmt::Display;

use ryo_plan::codec::{CodecPlan, Limit, Node, Number};
use ryo_plan::common::{Place, Ty};
use ryo_plan::examples::names::literals;
use ryo_plan::examples::nursery;
use ryo_plan::id::{FuncId, SqlId, TypeId};
use ryo_plan::literal::SqlPiece;
use ryo_plan::route::Segment;
use ryo_plan::statement::{Clause, Fragment, Piece, RowNode};

/// Each prints another text than the others, of lines without a blank at the
/// end.
fn all_differ<T: Display>(values: impl IntoIterator<Item = T>) {
    let mut texts: Vec<String> = values.into_iter().map(|v| v.to_string()).collect();
    for text in &texts {
        assert!(text.lines().all(|l| l == l.trim_end()), "{text}");
    }
    let count = texts.len();
    assert!(count > 1);
    texts.sort();
    let twice = texts.windows(2).find(|w| w[0] == w[1]);
    assert_eq!(twice, None, "of {count}");
}

/// Where a text for the database comes apart, and what in it is no text.
#[test]
fn pieces_of_a_statement() {
    let n = nursery();
    let statement = n.plans.statement(n.fell).unwrap();
    let splice = Piece::Splice {
        operand: 0,
        clause: Clause::Where,
    };
    let pieces: [&[Piece]; 24] = [
        &[],
        &["".into()],
        &["".into(), "".into()],
        &["a".into()],
        &["a".into(), "".into()],
        &["".into(), "a".into()],
        &["aa".into()],
        &["a".into(), "a".into()],
        &["a".into(), "".into(), "a".into()],
        &["$1".into()],
        &["$$1".into()],
        &[Piece::Parameter(0)],
        &["$".into(), "1".into()],
        &["$".into(), Piece::Parameter(0)],
        &[Piece::Parameter(0), "0".into()],
        &[Piece::Parameter(9)],
        &["{a0}".into()],
        &["{{a0}".into()],
        &[Piece::Alias(0)],
        &["{".into(), Piece::Alias(0)],
        &["{%0 where}".into()],
        &[splice],
        &["{|}".into()],
        &["{}".into()],
    ];
    all_differ(pieces.map(|p| {
        let mut statement = statement.clone();
        statement.steps[0].fragments = [Fragment::always(p)].into();
        statement
    }));
}

#[test]
fn pieces_of_a_literal() {
    let literal = nursery().plans.literals()[0].clone();
    let text = |s: &str| SqlPiece::Text(s.into());
    let pieces: [&[SqlPiece]; 14] = [
        &[],
        &[text("")],
        &[text("ab")],
        &[text("a"), text("b")],
        &[text("$1")],
        &[SqlPiece::Parameter(0)],
        &[SqlPiece::Parameter(0), text("0")],
        &[SqlPiece::Parameter(9)],
        &[text("{sql0}")],
        &[SqlPiece::Splice(Some(SqlId(0)))],
        &[text("{?}")],
        &[SqlPiece::Splice(None)],
        &[text("{"), SqlPiece::Splice(None)],
        &[text("{{?}")],
    ];
    all_differ(pieces.map(|p| {
        let mut literal = literal.clone();
        literal.pieces = p.into();
        literal
    }));
}

/// A column that may be missing is another, and so is one without that name.
#[test]
fn columns_of_a_literal() {
    let literal = nursery().plans.literal(literals::GROWTH).unwrap().clone();
    let columns = [("mean", true), ("mean", false), ("mean, optional", true)];
    all_differ(columns.map(|(name, required)| {
        let mut literal = literal.clone();
        literal.columns[2].name = name.into();
        literal.columns[2].required = required;
        literal
    }));
}

/// What is sent if a part of the page fails is not on the page before.
#[test]
fn what_stands_for_a_part_that_fails() {
    let n = nursery();
    let text = n.plans.markup(n.page).unwrap().to_string();
    assert!(text.contains(", or %6 if it fails"), "{text}");
}

/// The text of a segment that looks like what stands between segments.
#[test]
fn segments_of_a_path() {
    let n = nursery();
    let literal = |s: &str| Segment::Literal(s.into());
    let route = n.plans.route(n.trees).unwrap();
    let paths: [&[Segment]; 12] = [
        &[],
        &[literal("{0}")],
        &[Segment::Param(0)],
        &[literal("\\{0}")],
        &[literal("\\u{7b}0}")],
        &[literal("{0...}")],
        &[Segment::Rest(0)],
        &[literal("a/b")],
        &[literal("a"), literal("b")],
        &[literal("a")],
        &[literal("a ")],
        &[literal("a\n")],
    ];
    all_differ(paths.map(|p| {
        let mut route = route.clone();
        route.endpoint.path = p.into();
        route
    }));

    let page = n.plans.error_page(n.error_page).unwrap();
    let paths: [&[&str]; 5] = [&[], &["a/b"], &["a", "b"], &["a"], &["a "]];
    all_differ(paths.map(|p| {
        let mut page = page.clone();
        page.path = p.iter().map(|s| Box::from(*s)).collect();
        page
    }));
}

/// The name of a file stays in its line.
#[test]
fn the_file_of_a_place() {
    let plan = |file: &str| CodecPlan {
        nodes: [Node::leaf(TypeId::STR)].into(),
        place: Place::new(file, 0, 0),
    };
    let forged = plan("a:1:1\n  n0 t4: leaf\ncodec b").to_string();
    assert_eq!(forged.lines().count(), 2, "{forged}");
    all_differ(["a", "a\n", "a\\n", "a:1:1"].map(plan));
}

/// Two bounds that are no number are two values.
#[test]
fn bounds_that_are_no_number() {
    let bits = [0x7ff8 << 48, 0x7ff8 << 48 | 1, 0xfff8 << 48, 0, 1 << 63];
    all_differ(bits.map(|bits| Limit::Range {
        low: Some(Number::Float(bits)),
        high: None,
        below: false,
    }));
    assert_eq!(Number::Float(0.5f64.to_bits()).to_string(), "0.5f");
}

/// The page for what was not right belongs to the stage of the inputs, and is
/// shown where a route has none as well.
#[test]
fn a_page_for_a_route_without_inputs() {
    let n = nursery();
    let mut route = n.plans.route(n.rename).unwrap().clone();
    route.endpoint.path = [].into();
    route.endpoint.inputs = [].into();
    route.endpoint.ids = [].into();
    let invalid = route.invalid.as_mut().unwrap();
    invalid.inputs = [].into();
    let mut other = route.clone();
    other.invalid.as_mut().unwrap().page.0 += 1;
    let mut without = route.clone();
    without.invalid = None;
    all_differ([route, other, without]);
}

/// A type that may be null is another.
#[test]
fn types() {
    all_differ([
        Ty::of(TypeId::STR),
        Ty::nullable(TypeId::STR),
        Ty::of(TypeId::INT),
    ]);
}

/// Which column is whose, where the rows of a further step belong to one of
/// this step.
#[test]
fn rows_of_a_further_step() {
    let n = nursery();
    let mut statement = n.plans.statement(n.overview).unwrap().clone();
    for row in &mut statement.steps[0].rows {
        if let RowNode::Rows { parent, child, .. } = row {
            (*parent, *child) = (3, 1);
        }
    }
    let text = statement.to_string();
    // `c1` of step 1 is `c3` of this one.
    assert!(text.contains("rows of step 1 where c1 is c3"), "{text}");
}

/// The functions of `use` finish from the last to the first, and the text says
/// so.
#[test]
fn the_order_of_middleware() {
    let n = nursery();
    let mut route = n.plans.route(n.rename).unwrap().clone();
    route.middleware = [FuncId(1), FuncId(2)].into();
    let text = route.to_string();
    let (one, two) = (FuncId(1), FuncId(2));
    for line in [
        format!(" 6 middleware in {one}, {two}\n"),
        format!("10 middleware out {two}, {one}\n"),
    ] {
        assert!(text.contains(&line), "{line}{text}");
    }
}
