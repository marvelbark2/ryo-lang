//! `shop.ryo`: a route that anybody may call and that changes something, and
//! the client by which it asks another service.
//!
//! ```ryo
//! // Orders from outside.
//!
//! pub type WishLine { species: id<Species>, count: int(1..50) }
//!
//! pub type Wish {
//!   email: str(re"[^@ ]+@[^@ ]+")
//!   postcode: str(2..10)
//!   lines: [WishLine](1..20)
//!   note: str(..500)?
//!   require lines.len() < 10 || note != null else "Say where so many trees go"
//! }
//!
//! pub error SoldOut(species: id<Species>) -> 409
//!
//! type Quote { price: decimal(0.., scale: 2), days: int }
//!
//! type Parcel { purchase: id<Purchase>, postcode: str }
//!
//! type Search { postcode: str, late: bool }
//!
//! type Progress { purchase: id<Purchase>, at: time }
//!
//! client carrier with {
//!   base: env("CARRIER_URL", default: "https://carrier.test/v1"),
//!   auth: bearer(env("CARRIER_KEY")),
//!   headers: ["x-from": "nursery"],
//!   timeout: 3s
//! } {
//!   fn quote(postcode: str, weight: decimal) -> Quote? = get "/quotes/{postcode}" with { retries: 2 }
//!   fn book(parcel: Parcel) = post "/parcels" with { idempotent: true }
//!   fn track(search: Search) -> stream<Progress> = get "/parcels"
//! }
//!
//! post "/orders" (wish: Wish) with { rate_limit: rate(10, 1m), idempotent: true, public: true, transaction: false } {
//!   for line in wish.lines { require line.count < 40 else SoldOut(line.species) }
//!   let quote = carrier.quote(wish.postcode, wish.lines.sum_of(l => l.count) * 2.5)
//!   if quote == null { return respond({ reason: "Nobody drives there" }, status: 202) }
//!   if quote.days > 30 { return respond(quote, status: 202) }
//!   let purchase = transaction {
//!     let made = Purchase.insert({ email: wish.email, postcode: wish.postcode, note: wish.note })
//!     Line.insert_many(wish.lines.map(l => { purchase: made, species: l.species, count: l.count }))
//!     made
//!   }
//!   orders.confirm.enqueue(purchase.id, ["trees": quote.price])
//!   created(purchase.{ id, placed }, location: "/orders/{purchase.id}")
//! }
//! ```

use super::model::Model;
use super::names::{constants, functions, lets, patterns, tables, types};
use super::sql::always;
use super::{
    BIGINT, TEXT, UUID, answers, array, changes, column, endpoint, input, literal, record, route,
    statement, step, uses,
};
use crate::client::{ClientAnswer, ClientPlan, EnvPlan, Sent, SentAs};
use crate::codec::{Check, CodecPlan, Field, Limit, Node, Number, Shape};
use crate::common::{Content, DefaultValue, Place, Setting, Signature, Ty, Verb};
use crate::id::{ClientId, CodecId, EnvId, ResultId, RouteId, StatementId, TypeId};
use crate::plans::Plans;
use crate::route::{
    Endpoint, RateLimit, Resolve, ResultPlan, ResultRow, RoutePlan, Segment, Source,
};
use crate::statement::{Answer, ColumnType, Parameter, StatementPlan, Stored, Value};

fn at(line: u32, column: u32) -> Place {
    super::place("shop.ryo", line, column)
}

/// What the example and its other files use of this one.
pub(super) struct Shop {
    pub(super) order: RouteId,
    /// The three places at which it can give its result.
    pub(super) order_results: [ResultId; 3],
    pub(super) sold_out: CodecId,
    pub(super) insert_purchase: StatementId,
    pub(super) insert_lines: StatementId,
    pub(super) quote: ClientId,
    pub(super) book: ClientId,
    pub(super) track: ClientId,
    pub(super) carrier_url: EnvId,
    pub(super) carrier_key: EnvId,
}

pub(super) fn add(plans: &mut Plans, model: &Model, text: CodecId) -> Shop {
    let from_0 = Limit::Range {
        low: Some(Number::Decimal(0)),
        high: None,
        below: false,
    };
    let price = Node::leaf(TypeId::DECIMAL);
    let price = price.with([Check::Limit(from_0), Check::Limit(Limit::Scale(2))]);
    let quoted = plans.add(small_record(
        types::QUOTE,
        [("price", price), ("days", Node::leaf(TypeId::INT))],
        at(15, 6),
    ));
    let sorry = plans.add(small_record(
        types::SORRY,
        [("reason", Node::leaf(TypeId::STR))],
        at(37, 37),
    ));
    let purchase = || Node::new(types::PURCHASE_ID, Shape::Id(tables::PURCHASE));
    let receipt = plans.add(small_record(
        types::RECEIPT,
        [("id", purchase()), ("placed", Node::leaf(TypeId::TIME))],
        at(45, 11),
    ));
    let mut data = |codec, ty: TypeId, place| {
        plans.add(ResultPlan {
            row: ResultRow::Data(codec),
            ..answers([ty.into()], place)
        })
    };
    let order_results = [
        data(sorry, types::SORRY, at(37, 37)),
        data(quoted, types::QUOTE, at(38, 39)),
        data(receipt, types::RECEIPT, at(45, 11)),
    ];
    let wish = plans.add(wish());
    let insert_purchase = plans.add(insert_purchase());
    let insert_lines = plans.add(insert_lines());
    let species = Resolve {
        table: tables::SPECIES,
        find: functions::FIND_SPECIES,
        statement: model.species,
    };
    let reached = [
        uses(model.species),
        uses(insert_purchase),
        uses(insert_lines),
    ];
    let order = plans.add(RoutePlan {
        endpoint: Endpoint {
            inputs: [input("wish", types::WISH, Source::Body(wish))].into(),
            ids: [species].into(),
            statements: reached.into(),
            rate_limit: Some(RateLimit {
                scope: "post /orders".into(),
                keyed: false,
                value: lets::ORDER_RATE,
            }),
            ..endpoint([literal("orders")])
        },
        results: order_results.into(),
        transaction: false,
        idempotent: true,
        ..route(Verb::Post, functions::ORDER, at(34, 1))
    });

    let weight = plans.add(CodecPlan {
        nodes: [Node::leaf(TypeId::DECIMAL)].into(),
        place: at(29, 35),
    });
    let parcel = plans.add(small_record(
        types::PARCEL,
        [
            ("purchase", purchase()),
            ("postcode", Node::leaf(TypeId::STR)),
        ],
        at(17, 6),
    ));
    let search = plans.add(small_record(
        types::SEARCH,
        [
            ("postcode", Node::leaf(TypeId::STR)),
            ("late", Node::leaf(TypeId::BOOL)),
        ],
        at(19, 6),
    ));
    let progress = plans.add(small_record(
        types::PROGRESS,
        [("purchase", purchase()), ("at", Node::leaf(TypeId::TIME))],
        at(21, 6),
    ));
    let quote = plans.add(ClientPlan {
        path: [literal("quotes"), Segment::Param(0)].into(),
        sent: [
            sent("postcode", SentAs::Path, text),
            sent("weight", SentAs::Query, weight),
        ]
        .into(),
        retries: Setting::Known(2),
        answer: ClientAnswer::Value(Content::Json(quoted)),
        signature: Signature::waiting(
            [TypeId::STR.into(), TypeId::DECIMAL.into()],
            [Ty::nullable(types::QUOTE)],
        ),
        ..of_the_carrier("quote", Verb::Get, at(29, 6))
    });
    let book = plans.add(ClientPlan {
        path: [literal("parcels")].into(),
        sent: [sent("parcel", SentAs::Body, parcel)].into(),
        idempotent: true,
        signature: Signature::waiting([types::PARCEL.into()], []),
        ..of_the_carrier("book", Verb::Post, at(30, 6))
    });
    let track = plans.add(ClientPlan {
        path: [literal("parcels")].into(),
        sent: [sent("search", SentAs::Fields, search)].into(),
        answer: ClientAnswer::Stream(Content::Json(progress)),
        signature: Signature::waiting([types::SEARCH.into()], [types::PROGRESS_STREAM.into()]),
        ..of_the_carrier("track", Verb::Get, at(31, 6))
    });
    let address = plans.add(CodecPlan {
        nodes: [Node::leaf(types::URL)].into(),
        place: at(24, 9),
    });
    let secret = plans.add(CodecPlan {
        nodes: [Node::leaf(TypeId::SECRET)].into(),
        place: at(25, 16),
    });
    Shop {
        order,
        order_results,
        sold_out: plans.add(sold_out()),
        insert_purchase,
        insert_lines,
        quote,
        book,
        track,
        carrier_url: plans.add(EnvPlan {
            name: "CARRIER_URL".into(),
            shape: "Url".into(),
            codec: address,
            default: Some(DefaultValue::Constant(constants::CARRIER)),
            reader: "carrier.base".into(),
            signature: Signature::direct([], [types::URL.into()]),
            place: at(24, 9),
        }),
        carrier_key: plans.add(EnvPlan {
            name: "CARRIER_KEY".into(),
            shape: "secret".into(),
            codec: secret,
            default: None,
            reader: "carrier.auth".into(),
            signature: Signature::direct([], [TypeId::SECRET.into()]),
            place: at(25, 16),
        }),
    }
}

/// The program of a record whose fields have no parts.
fn small_record<const N: usize>(ty: TypeId, fields: [(&str, Node); N], place: Place) -> CodecPlan {
    let numbered = (0u32..).zip(&fields);
    let all: Vec<Field> = numbered
        .map(|(n, (name, _))| Field::required(*name, n, n))
        .collect();
    let mut nodes: Vec<Node> = fields.into_iter().map(|(_, node)| node).collect();
    nodes.push(Node::new(ty, Shape::Record(all.into())));
    CodecPlan {
        nodes: nodes.into(),
        place,
    }
}

/// The body: a text with a pattern, a list with a number of records, each with
/// a range, and a condition on the whole.
fn wish() -> CodecPlan {
    let count = Limit::Range {
        low: Some(Number::Int(1)),
        high: Some(Number::Int(50)),
        below: false,
    };
    let long = |low, high| {
        let high = Some(high);
        Check::Limit(Limit::Count { low, high })
    };
    let line = [
        Field::required("species", 0, 0),
        Field::required("count", 1, 1),
    ];
    let wish = [
        Field::required("email", 0, 4),
        Field::required("postcode", 1, 5),
        Field::required("lines", 2, 3),
        Field::required("note", 3, 6),
    ];
    let says_where = Check::Require {
        test: functions::SAYS_WHERE,
        message: "Say where so many trees go".into(),
    };
    let nodes = [
        Node::new(types::SPECIES_ID, Shape::Id(tables::SPECIES)),
        Node::leaf(TypeId::INT).with([Check::Limit(count)]),
        Node::new(types::WISH_LINE, Shape::Record(line.into())),
        Node::new(types::WISH_LINES, Shape::List(2)).with([long(1, 20)]),
        Node::leaf(TypeId::STR).with([Check::Pattern(patterns::EMAIL)]),
        Node::leaf(TypeId::STR).with([long(2, 10)]),
        Node::leaf(Ty::nullable(TypeId::STR)).with([long(0, 500)]),
        Node::new(types::WISH, Shape::Record(wish.into())).with([says_where]),
    ];
    CodecPlan {
        nodes: nodes.into(),
        place: at(5, 10),
    }
}

fn sold_out() -> CodecPlan {
    let error = Shape::Error {
        name: "SoldOut".into(),
        status: 409,
        fields: [Field::required("species", 0, 0)].into(),
    };
    let nodes = [
        Node::new(types::SPECIES_ID, Shape::Id(tables::SPECIES)),
        Node::new(types::SOLD_OUT, error),
    ];
    CodecPlan {
        nodes: nodes.into(),
        place: at(13, 11),
    }
}

const TIME: Stored = Stored::of(ColumnType::Timestamptz);

fn insert_purchase() -> StatementPlan {
    let text = always(
        "insert into purchase (id, email, postcode, note, placed) \
         values ($1, $2, $3, $4, $5) returning id, email, postcode, note, placed",
    );
    let parameters = [
        Parameter::writes("id", Value::Operand(0), UUID),
        Parameter::writes("email", Value::Operand(1), TEXT),
        Parameter::writes("postcode", Value::Operand(2), TEXT),
        Parameter::writes("note", Value::Operand(3), TEXT),
        Parameter::writes("placed", Value::Operand(4), TIME),
    ];
    let rows = [
        column(0, types::PURCHASE_ID, UUID),
        column(1, TypeId::STR, TEXT),
        column(2, TypeId::STR, TEXT),
        column(3, Ty::nullable(TypeId::STR), TEXT),
        column(4, TypeId::TIME, TIME),
        record(types::PURCHASE, [0, 1, 2, 3, 4]),
    ];
    let operands = [
        types::PURCHASE_ID.into(),
        TypeId::STR.into(),
        TypeId::STR.into(),
        Ty::nullable(TypeId::STR),
        TypeId::TIME.into(),
    ];
    StatementPlan {
        steps: [step([text], parameters, rows)].into(),
        tables: changes([], tables::PURCHASE),
        ..statement(
            Answer::One(None),
            Signature::waiting(operands, [types::PURCHASE.into()]),
            at(40, 16),
        )
    }
}

/// Many rows with one statement: each field of all of them is one array.
fn insert_lines() -> StatementPlan {
    let text = always(
        "insert into line (id, purchase_id, species_id, count) \
         select * from unnest($1, $2, $3, $4)",
    );
    let all = |name: &str, field, column| {
        let value = Value::Field { operand: 0, field };
        Parameter::writes(name, value, array(column))
    };
    let parameters = [
        all("id", 0, UUID.column),
        all("purchase", 1, UUID.column),
        all("species", 2, UUID.column),
        all("count", 3, BIGINT.column),
    ];
    StatementPlan {
        steps: [step([text], parameters, [])].into(),
        tables: changes([], tables::LINE),
        ..statement(
            Answer::Done,
            Signature::waiting([types::LINES.into()], []),
            at(41, 5),
        )
    }
}

fn sent(name: &str, to: SentAs, codec: CodecId) -> Sent {
    Sent {
        name: name.into(),
        to,
        codec,
    }
}

/// A function of the client, with the options that all of them have.
fn of_the_carrier(function: &str, verb: Verb, place: Place) -> ClientPlan {
    ClientPlan {
        client: "carrier".into(),
        function: function.into(),
        verb,
        path: Box::default(),
        sent: Box::default(),
        base: Setting::Startup(lets::CARRIER_BASE),
        auth: Some(lets::CARRIER_AUTH),
        headers: [lets::CARRIER_HEADERS].into(),
        timeout: Setting::Known(3_000_000),
        retries: Setting::Known(0),
        idempotent: false,
        answer: ClientAnswer::Nothing,
        signature: Signature::default(),
        place,
    }
}
