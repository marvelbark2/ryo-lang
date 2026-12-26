//! What becomes of a result (§13.1). The codecs and the statements are those
//! that later tasks make: here they are written by hand.

use crate::golden::holds;
use crate::programs;
use ryo_ir::image::ImageBuilder;
use ryo_ir::lower::call::{close, functions};
use ryo_ir::text;
use ryo_plan::codec::{CodecPlan, Field, Node, Shape};
use ryo_plan::common::{Place, Signature, Ty as PlanTy};
use ryo_plan::statement::{Answer, Clause, Fragment, Piece, StatementPlan, Step};
use ryo_sema::calls::Calls;
use ryo_sema::hir::{ExprKind, ResultRow};
use ryo_sema::ty::{Ty, TyKind};

const TEXT: &str = r#"type Item { title: str, pages: int }

enum Level { low, high }

route GET "/text" { "pong" }

route GET "/level" { Level.high }

route GET "/nothing" { rest() }

fn rest() { pause(1ms) }

fn record(item: Item) -> Response { respond(item) }

fn whole_list(items: [Item]) -> Response { respond(items, status: 201) }

fn already(answer: Response) -> Response { respond(answer) }

fn markup(part: html) -> Response { respond(part) }

fn numbers(all: stream<int>) -> Response { respond(all) }

fn items(all: stream<Item>) -> Response { respond(all) }

fn page(all: stream<html>) -> Response { respond(all) }

fn listed(q: query<Item>) -> Response { respond(q) }
"#;

fn place() -> Place {
    Place::new("main.ryo", 0, 0)
}

/// The codec of an `Item`, or with `is_list` that of a list of them.
fn codec(item: PlanTy, list: Option<PlanTy>) -> CodecPlan {
    let fields = [
        Field::required("title", 0, 0),
        Field::required("pages", 1, 1),
    ];
    let mut nodes = vec![
        Node::leaf(ryo_plan::id::TypeId::STR),
        Node::leaf(ryo_plan::id::TypeId::INT),
        Node::new(item, Shape::Record(fields.into())),
    ];
    nodes.extend(list.map(|list| Node::new(list, Shape::List(2))));
    CodecPlan {
        nodes: nodes.into(),
        place: place(),
    }
}

/// The statement of `respond(q)`: every clause is that of the query.
fn statement(query: PlanTy, list: PlanTy) -> StatementPlan {
    let clause = |clause| Piece::Splice { operand: 0, clause };
    let pieces = [
        "select ".into(),
        clause(Clause::Select),
        " from ".into(),
        clause(Clause::From),
        " where ".into(),
        clause(Clause::Where),
        " order by ".into(),
        clause(Clause::Order),
        " limit ".into(),
        clause(Clause::Limit),
        " offset ".into(),
        clause(Clause::Offset),
    ];
    let step = Step {
        fragments: [Fragment::always(pieces)].into(),
        parameters: Box::default(),
        rows: Box::default(),
        refusals: Box::default(),
    };
    StatementPlan {
        literal: None,
        steps: [step].into(),
        answer: Answer::Rows,
        on: None,
        tables: Box::default(),
        indexes: Box::default(),
        signature: Signature::waiting([query], [list]),
        place: place(),
    }
}

#[test]
fn results_become_responses() {
    let mut fixture = programs::program("results", TEXT);
    let program = &mut fixture.program;
    let item = program.bodies().iter().find_map(|(_, body)| {
        let mut exprs = body.exprs().iter();
        exprs.find_map(|(_, expr)| match program.types.kind(expr.ty) {
            TyKind::Stream(item) if item != Ty::INT && item != Ty::HTML => Some(item),
            _ => None,
        })
    });
    let item = item.expect("an `Item`");
    let list = program.types.list(item);
    let library = programs::library(&fixture);
    let calls = Calls::new(&fixture.program, &library);
    let mut image = ImageBuilder::new([0; 32]);
    let mut whole = programs::lowering(&fixture, &calls, &mut image);
    let types = [item, list].map(|ty| PlanTy::from(whole.value_type(ty).expect("a type")));
    let of_item = whole.plans.add(codec(types[0], None));
    let of_list = whole.plans.add(codec(types[0], Some(types[1])));
    whole.codecs.extend([(item, of_item), (list, of_list)]);
    for (id, body) in fixture.program.bodies().iter() {
        for (node, expr) in body.exprs().iter() {
            let ExprKind::ResultConversion(conversion) = &expr.kind else {
                continue;
            };
            if conversion.row != ResultRow::Query {
                continue;
            }
            let query = body.exprs()[conversion.operand.expect("a query")].ty;
            let own = whole.value_type(query).expect("a type").into();
            let known = whole.plans.add(statement(own, types[1]));
            whole.codecs.insert(query, of_list);
            whole.statements.insert((id, node), known);
        }
    }
    assert_eq!(whole.statements.len(), 1);
    functions(&mut whole).expect("functions");
    close(&mut whole).expect("plans");
    assert_eq!(whole.missing, []);
    let plans = whole.plans.to_string();
    let image = image.finish().expect("an image");
    ryo_ir::verify::verify(&image).expect("a sound image");
    let mut code = String::new();
    text::print(&mut code, &image).expect("a text");
    code += "\n";
    code += &plans;
    assert!(holds("results", &code), "it differs");
}

/// Without a codec or a statement there is a note, and no function.
#[test]
fn what_has_no_codec_is_missing() {
    let fixture = programs::program("results", TEXT);
    let (_, missing) = programs::lower(&fixture).expect("an image");
    let missing: Vec<&str> = missing.iter().map(|one| one.what).collect();
    assert_eq!(missing, ["a codec", "a codec", "a codec", "a codec"]);
}
