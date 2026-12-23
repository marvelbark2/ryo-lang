//! Plans that are many or go deep. Nothing here recurses with them, and
//! nothing takes time by the square of their number: with either, these tests
//! would end in an overflow of the stack or not at all.

#[path = "plan_image.rs"]
mod image;

use image::{finished, with};
use ryo_ir::image::{ImageErrorKind, Section};
use ryo_ir::plan::{read, write};
use ryo_plan::check::{Entry, Problem};
use ryo_plan::codec::{CodecPlan, Field, Node, Shape};
use ryo_plan::common::Place;
use ryo_plan::examples::{self, nursery};
use ryo_plan::id::{CodecId, PlanId, SqlId, TypeId};
use ryo_plan::literal::{SqlLiteral, SqlPiece};
use ryo_plan::markup::{MarkupPiece, MarkupPlan};
use ryo_plan::route::Source;
use ryo_plan::{Counts, Plans};

const COUNTS: Counts = Counts {
    types: 13,
    functions: 0,
    constants: 1,
    lets: 0,
    contexts: 0,
    patterns: 0,
};

const MANY: u32 = 100_000;

fn place() -> Place {
    Place::new("a.ryo", 0, 0)
}

fn program(nodes: impl Into<Box<[Node]>>) -> CodecPlan {
    CodecPlan {
        nodes: nodes.into(),
        place: place(),
    }
}

/// Goes into an image, comes out, and prints.
fn there_and_back(plans: &Plans) {
    let mut b = with(&COUNTS);
    write(plans, &mut b).unwrap();
    let back = read(&finished(b)).unwrap();
    assert!(back == *plans);
    assert!(back.to_string().lines().count() > MANY as usize);
}

/// A list of a list of a list, and a record with as many fields.
#[test]
fn a_program_of_many_nodes() {
    let mut nodes = vec![Node::leaf(TypeId::STR)];
    nodes.extend((1..MANY).map(|n| Node::new(TypeId::STR, Shape::List(n - 1))));
    let fields = (0..MANY).map(|n| Field::required(format!("f{n}"), n, n));
    nodes.push(Node::new(TypeId::STR, Shape::Record(fields.collect())));
    let mut plans = Plans::new();
    plans.add(program(nodes));
    there_and_back(&plans);
}

/// Programs that are each the next one, and the last a leaf or the first.
#[test]
fn a_chain_of_programs() {
    let chain = |last: Shape| {
        let mut plans = Plans::new();
        for n in 1..MANY {
            let next = Shape::Program(CodecId(n));
            plans.add(program([Node::new(TypeId::STR, next)]));
        }
        plans.add(program([Node::new(TypeId::STR, last)]));
        plans
    };
    there_and_back(&chain(Shape::Leaf));

    let ring = chain(Shape::Program(CodecId(0)));
    let error = ring.check(&COUNTS).unwrap_err();
    assert_eq!(error.entry, Entry::Plan(PlanId(0)));
    let Problem::Rule(what) = error.problem else {
        panic!("{error}");
    };
    let refused = write(&ring, &mut with(&COUNTS)).unwrap_err();
    let kind = ImageErrorKind::Structure(what);
    assert_eq!(
        (refused.section, refused.entry, refused.kind),
        (Section::Plans, 0, kind)
    );
}

/// As many routes as the program has nodes that they all read, and each node an
/// `id` that somebody has to resolve. Behind it is a chain of programs.
#[test]
fn routes_that_read_one_program() {
    let n = nursery();
    let mut plans = n.plans.clone();
    let count = MANY / 4;
    let order = plans.route(n.order).unwrap().clone();
    let model = plans.codec(n.branch).unwrap().nodes[0].ty;
    let id = Node::new(model, Shape::Id(order.endpoint.ids[0].table));
    let many = plans.add(program(vec![id; count as usize]));
    let mut last = many;
    for _ in 0..count {
        last = plans.add(program([Node::new(model, Shape::Program(last))]));
    }
    let mut route = order;
    route.endpoint.inputs[0].source = Source::Body(many);
    for _ in 0..count {
        plans.add(route.clone());
    }
    assert_eq!(plans.check(&examples::COUNTS), Ok(()));

    // The end of the chain leads to these `id`s too.
    route.endpoint.inputs[0].source = Source::Body(last);
    route.endpoint.ids = [].into();
    let missing = plans.add(route);
    let error = plans.check(&examples::COUNTS).unwrap_err();
    assert_eq!(error.entry, Entry::Plan(missing.into()));
}

/// Each literal has the one before it inside twice. Nobody writes the text
/// out, which would be as long as two to the power of their number.
#[test]
fn a_chain_of_literals() {
    let model = SqlLiteral {
        pieces: [].into(),
        parameters: [].into(),
        place: place(),
        ..nursery().plans.literals()[0].clone()
    };
    let mut plans = Plans::new();
    plans.add_literal(model.clone());
    for n in 1..MANY {
        let before = SqlPiece::Splice(Some(SqlId(n - 1)));
        plans.add_literal(SqlLiteral {
            pieces: [before.clone(), before].into(),
            ..model.clone()
        });
    }
    there_and_back(&plans);
}

/// One page of many holes.
#[test]
fn markup_of_many_pieces() {
    let n = nursery();
    let page = n.plans.markup(n.fallback).unwrap();
    let hole = |n: u32| match n % 2 {
        0 => MarkupPiece::Constant("<hr>".into()),
        _ => MarkupPiece::Deferred {
            component: ryo_plan::id::FuncId(0),
            name: "a".into(),
            arguments: [].into(),
            fallback: None,
        },
    };
    let mut signature = page.signature.clone();
    signature.params = [].into();
    signature.results = [].into();
    let mut plans = Plans::new();
    plans.add(MarkupPlan {
        pieces: (0..MANY).map(hole).collect(),
        document: false,
        signature,
        place: place(),
    });
    let counts = Counts {
        functions: 1,
        ..COUNTS
    };
    let mut b = with(&counts);
    write(&plans, &mut b).unwrap();
    assert!(read(&finished(b)).unwrap() == plans);
}
