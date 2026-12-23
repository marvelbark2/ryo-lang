//! `office.ryo`: a page of HTML, its markup, and the page that a group shows if
//! something is wrong.
//!
//! What the source has of blanks between elements is not in the constants of
//! these plans. They are no statement about which of them are kept.
//!
//! ```ryo
//! // The pages of the office.
//!
//! type TreeName = Tree.{ id, label, stage }
//!
//! type Naming { name: str(1..60) }
//!
//! group "/office" with { error_page: Oops, use: [timed] } {
//!   require grower.chief else Forbidden("Only the chief has an office")
//!
//!   get "/beds/{bed}" (bed: Bed) {
//!     let trees = bed.trees.order_by(t => t.label).{ ...TreeName }.all()
//!     <html lang="en">
//!       <head>
//!         <title>{bed.name}</title>
//!         <link rel="stylesheet" href="/assets/office.css">
//!       </head>
//!       <body class={if bed.shade { "dim" } else { "bright" }}>
//!         <h1>{bed.name}</h1>
//!         <input type="checkbox" checked={bed.shade} disabled>
//!         <a href="/api/beds/{bed.id}/trees">All of it</a>
//!         <ul>{for tree in trees { <TreeLine tree={tree} /> }}</ul>
//!         <Deferred of={Growing} bed={bed.id} />
//!         <Deferred of={Keeping} bed={bed.id} fallback={<hr>} />
//!       </body>
//!     </html>
//!   }
//!
//!   post "/beds/{bed}" (bed: Bed, naming: Naming) with { invalid: NameForm } {
//!     bed.update({ name: naming.name })
//!     redirect("/office/beds/{bed.id}")
//!   }
//!
//!   get "/labels" { stream(str) { out => for tree in Tree { out.send(tree.label) } } }
//!
//!   delete "/trees/{tree}" (tree: Tree) { fell(tree, 0f) }
//! }
//!
//! fn NameForm(bed: Bed, naming: Form<Naming>) -> html {
//!   <form action="/office/beds/{bed.id}" method="post"><Field form={naming} name="name" label="Name" /></form>
//! }
//!
//! fn TreeLine(tree: TreeName) -> html {
//!   <li id="tree-{tree.id}">
//!     <b>{tree.label}</b>
//!     <form action="/office/trees/{tree.id}" method="delete"><button>Fell it</button></form>
//!   </li>
//! }
//!
//! fn PriceTag(price: decimal(0.., scale: 2), seal: Raw) -> html {
//!   <p data-price={price}>{price}{seal}</p>
//! }
//!
//! fn Growing(bed: id<Bed>) -> html { <p>{growth(bed, null).len()} stages</p> }
//!
//! fn Keeping(bed: id<Bed>) -> html { <p>One of {overview().len()} beds</p> }
//!
//! fn Oops(e: Error) -> html { <p>{e.message}</p> }
//!
//! fn timed(asked: Request, rest: () -> Response) -> Response { rest() }
//! ```

use super::api::the_bed;
use super::model::{Model, of_the_caller, the_caller};
use super::names::{contexts, functions, tables, types};
use super::reports::Reports;
use super::sql::{always, enforced};
use super::{
    TEXT, UUID, answers, changes, column, endpoint, input, literal, read, record, route, statement,
    step, uses,
};
use crate::codec::{Check, CodecPlan, Field, Limit, Node, Shape};
use crate::common::{Content, Place, Signature, Verb};
use crate::id::{CodecId, ErrorPageId, MarkupId, ResultId, RouteId, StatementId, TypeId};
use crate::markup::{AttributeKind, Escape, HoleValue, MarkupPiece, MarkupPlan};
use crate::plans::Plans;
use crate::route::{
    Endpoint, ErrorPagePlan, Guard, Invalid, ResultPlan, ResultRow, RoutePlan, Segment, Source,
};
use crate::statement::{Answer, Parameter, Refusal, RowError, StatementPlan, Step, Value};

fn at(line: u32, column: u32) -> Place {
    super::place("office.ryo", line, column)
}

/// What the example uses of this file.
pub(super) struct Office {
    pub(super) bed_page: RouteId,
    pub(super) rename: RouteId,
    pub(super) renamed: StatementId,
    pub(super) names: StatementId,
    pub(super) page: MarkupId,
    pub(super) fallback: MarkupId,
    pub(super) tree_line: MarkupId,
    pub(super) price_tag: MarkupId,
    pub(super) labels_result: ResultId,
    pub(super) felled_result: ResultId,
    pub(super) error_page: ErrorPageId,
}

/// `text` is the program of a `str`.
pub(super) fn add(plans: &mut Plans, model: &Model, reports: &Reports, text: CodecId) -> Office {
    let names = plans.add(tree_names());
    let shown = plans.add(ResultPlan {
        row: ResultRow::Html,
        ..answers([TypeId::HTML.into()], at(12, 5))
    });
    // The last four are what the parts that come later need.
    let reached = [
        uses(model.bed),
        uses(model.grower),
        uses(names),
        uses(reports.since),
        uses(reports.since_ever),
        uses(reports.growth),
        uses(reports.overview),
    ];
    let guards = [
        Guard::Require(functions::ONLY_THE_CHIEF),
        Guard::Context(contexts::GROWER),
    ];
    let bed_page = plans.add(RoutePlan {
        endpoint: Endpoint {
            guards: guards.into(),
            inputs: [input("bed", types::BED, Source::PathRow(the_bed(model)))].into(),
            statements: reached.into(),
            ..endpoint([literal("office"), literal("beds"), Segment::Param(0)])
        },
        results: [shown].into(),
        error_page: Some(functions::OOPS),
        middleware: [functions::TIMED].into(),
        ..route(Verb::Get, functions::BED_PAGE, at(10, 3))
    });
    let naming = plans.add(CodecPlan {
        nodes: [
            Node::leaf(TypeId::STR).with([Check::Limit(Limit::Count {
                low: 1,
                high: Some(60),
            })]),
            Node::new(
                types::NAMING,
                Shape::Record([Field::required("name", 0, 0)].into()),
            ),
        ]
        .into(),
        place: at(5, 6),
    });
    let renamed = plans.add(rename());
    let reached = [uses(model.bed), uses(model.grower), uses(renamed)];
    // It gives what `redirect` gives, which is a response already.
    let rename = plans.add(RoutePlan {
        endpoint: Endpoint {
            guards: guards.into(),
            inputs: [
                input("bed", types::BED, Source::PathRow(the_bed(model))),
                input("naming", types::NAMING, Source::Body(naming)),
            ]
            .into(),
            statements: reached.into(),
            ..endpoint([literal("office"), literal("beds"), Segment::Param(0)])
        },
        invalid: Some(Invalid {
            page: functions::NAME_FORM,
            inputs: [0, 1].into(),
        }),
        error_page: Some(functions::OOPS),
        middleware: [functions::TIMED].into(),
        ..route(Verb::Post, functions::RENAME, at(28, 3))
    });
    Office {
        bed_page,
        rename,
        renamed,
        names,
        page: plans.add(page()),
        fallback: plans.add(markup(
            [constant("<hr>")],
            Signature::direct([], [TypeId::HTML.into()]),
            at(23, 55),
        )),
        tree_line: plans.add(tree_line()),
        price_tag: plans.add(price_tag()),
        labels_result: plans.add(ResultPlan {
            row: ResultRow::Stream(Content::Json(text)),
            ..answers([types::TEXTS.into()], at(33, 19))
        }),
        felled_result: plans.add(ResultPlan {
            row: ResultRow::Empty,
            ..answers([], at(35, 41))
        }),
        error_page: plans.add(ErrorPagePlan {
            path: ["office".into()].into(),
            page: functions::OOPS,
            place: at(7, 24),
        }),
    }
}

fn rename() -> StatementPlan {
    let text = always(
        "with changed as (update bed set name = $2 where id = $1 returning 1) \
         select exists (select 1 from changed)",
    );
    let parameters = [
        Parameter::new(Value::Operand(0), UUID),
        Parameter::writes("name", Value::Operand(1), TEXT),
    ];
    let refusal = Refusal {
        column: 0,
        error: RowError::NotFound(tables::BED),
    };
    StatementPlan {
        steps: [Step {
            refusals: [refusal].into(),
            ..step([text], parameters, [])
        }]
        .into(),
        tables: changes([], tables::BED),
        indexes: ["bed_pkey".into()].into(),
        ..statement(
            Answer::Done,
            Signature::waiting([types::BED_ID.into(), TypeId::STR.into()], []),
            at(29, 5),
        )
    }
}

fn tree_names() -> StatementPlan {
    let fragments = [
        always("select {a0}.id, {a0}.label, {a0}.stage from tree {a0} where {a0}.bed_id = $1"),
        enforced(&format!(" and {}", of_the_caller(0, 1, 2, 3))),
        always(" order by {a0}.label, {a0}.id"),
    ];
    let [chief, badge] = the_caller();
    let rows = [
        column(0, types::TREE_ID, UUID),
        column(1, TypeId::STR, TEXT),
        column(2, types::STAGE, TEXT),
        record(types::TREE_NAME, [0, 1, 2]),
    ];
    let parameters = [Parameter::new(Value::Operand(0), UUID), chief, badge];
    StatementPlan {
        steps: [step(fragments, parameters, rows)].into(),
        tables: read([tables::BED, tables::TREE]),
        indexes: ["tree_bed_id_label_key".into(), "bed_pkey".into()].into(),
        ..statement(
            Answer::Rows,
            Signature::waiting([types::BED_ID.into()], [types::TREE_NAMES.into()]),
            at(11, 17),
        )
    }
}

fn markup(pieces: impl Into<Box<[MarkupPiece]>>, signature: Signature, place: Place) -> MarkupPlan {
    MarkupPlan {
        pieces: pieces.into(),
        document: false,
        signature,
        place,
    }
}

fn constant(text: &str) -> MarkupPiece {
    MarkupPiece::Constant(text.into())
}

fn content(operand: u32, escape: Escape) -> MarkupPiece {
    MarkupPiece::Content {
        operand,
        escape,
        scale: None,
    }
}

fn attribute(name: &str, kind: AttributeKind, value: HoleValue) -> MarkupPiece {
    MarkupPiece::Attribute {
        name: name.into(),
        kind,
        value,
        scale: None,
    }
}

/// Its operands: the name, the class, whether there is shade, the address, the
/// lines, the id of the bed, and what is sent if the second part fails.
fn page() -> MarkupPlan {
    let part = |component, name: &str, fallback| MarkupPiece::Deferred {
        component,
        name: name.into(),
        arguments: [5].into(),
        fallback,
    };
    let style = HoleValue::Asset("office.css".into());
    let pieces = [
        constant("<html lang=\"en\"><head><title>"),
        content(0, Escape::Text),
        constant("</title><link rel=\"stylesheet\""),
        attribute("href", AttributeKind::Address, style),
        constant("></head><body"),
        attribute("class", AttributeKind::Class, HoleValue::Operand(1)),
        constant("><h1>"),
        content(0, Escape::Text),
        constant("</h1><input type=\"checkbox\""),
        attribute("checked", AttributeKind::Flag, HoleValue::Operand(2)),
        constant(" disabled><a"),
        attribute("href", AttributeKind::Address, HoleValue::Operand(3)),
        constant(">All of it</a><ul>"),
        content(4, Escape::Markup),
        constant("</ul>"),
        part(functions::GROWING, "Growing", None),
        part(functions::KEEPING, "Keeping", Some(6)),
        constant("</body></html>"),
    ];
    let operands = [
        TypeId::STR.into(),
        TypeId::STR.into(),
        TypeId::BOOL.into(),
        types::PATH.into(),
        types::PAGES.into(),
        types::BED_ID.into(),
        TypeId::HTML.into(),
    ];
    MarkupPlan {
        document: true,
        ..markup(
            pieces,
            Signature::direct(operands, [TypeId::HTML.into()]),
            at(12, 5),
        )
    }
}

/// With a form that is sent as a `delete`. Its operands: the text of the
/// attribute `id`, the label, and the address.
fn tree_line() -> MarkupPlan {
    let action = AttributeKind::Action(Verb::Delete);
    let pieces = [
        constant("<li"),
        attribute("id", AttributeKind::Plain, HoleValue::Operand(0)),
        constant("><b>"),
        content(1, Escape::Text),
        constant("</b><form"),
        attribute("action", action, HoleValue::Operand(2)),
        constant(" method=\"post\"><button>Fell it</button></form></li>"),
    ];
    let operands = [TypeId::STR.into(), TypeId::STR.into(), types::PATH.into()];
    markup(
        pieces,
        Signature::direct(operands, [TypeId::HTML.into()]),
        at(43, 3),
    )
}

/// With a `decimal` that is written with two digits, and a text that the
/// program vouches for.
fn price_tag() -> MarkupPlan {
    let pieces = [
        constant("<p"),
        MarkupPiece::Attribute {
            name: "data-price".into(),
            kind: AttributeKind::Plain,
            value: HoleValue::Operand(0),
            scale: Some(2),
        },
        constant(">"),
        MarkupPiece::Content {
            operand: 0,
            escape: Escape::Text,
            scale: Some(2),
        },
        content(1, Escape::Raw),
        constant("</p>"),
    ];
    let operands = [TypeId::DECIMAL.into(), types::RAW.into()];
    markup(
        pieces,
        Signature::direct(operands, [TypeId::HTML.into()]),
        at(50, 3),
    )
}
