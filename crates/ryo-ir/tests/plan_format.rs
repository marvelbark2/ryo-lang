//! The bytes of plans are part of the format of the image, and so this file
//! says what they are.

#[path = "plan_image.rs"]
mod image;
#[path = "plan_small.rs"]
mod small;

use core::fmt::Debug;

use image::{finished, with};
use ryo_ir::image::{Section, VERSION};
use ryo_ir::lir::wire::{Bytes, Wire};
use ryo_ir::plan::{read, write};
use ryo_plan::client::{ClientAnswer, SentAs};
use ryo_plan::codec::{Check, Limit, Number, Presence, Shape};
use ryo_plan::common::{Content, DefaultValue, Isolation, Setting, Verb};
use ryo_plan::id::{ConstId, ContextId, FuncId, LetId, PatternId, PlanId};
use ryo_plan::literal::{SqlPiece, SqlTerminal};
use ryo_plan::markup::{AttributeKind, Escape, HoleValue, MarkupPiece};
use ryo_plan::route::{Guard, Lookup, Resolve, ResultRow, Segment, Source};
use ryo_plan::statement::{
    Answer, Clause, ColumnType, Order, Piece, RowError, RowNode, Value, When,
};
use ryo_plan::table::{ObjectKind, OnDelete, StoredDefault, TableKey};
use ryo_plan::work::{Cron, Every};
use small::{
    CODEC, COUNTS, LITERALS_BYTES, SMALL, STATEMENT, TABLE, TABLES_BYTES, small, stored, ty,
};

/// What to do if a test of this file fails.
const CHANGED: &str = "the bytes of plans are another format than before. If that is meant, the \
     image needs a new `VERSION`, and that is the integrator's to give: ask for it, and change \
     the bytes of `plan_small.rs` in the same commit";

#[test]
fn the_bytes_are_those_of_this_version() {
    assert_eq!(VERSION, 1, "`plan_small.rs` has the bytes of version 1");
    let plans = small();
    let mut b = with(&COUNTS);
    write(&plans, &mut b).unwrap();
    let image = finished(b);
    assert_eq!(image.plans().len(), SMALL.len());
    for (n, (kind, bytes)) in (0..).zip(SMALL) {
        let entry = &image.plans()[n as usize];
        let id = PlanId(n);
        assert_eq!(entry.kind, kind, "{id}: {CHANGED}");
        let found = image.plan_bytes(id.into()).unwrap();
        assert_eq!(found, bytes.concat(), "{id}: {CHANGED}");
    }
    for (section, bytes) in [
        (Section::Tables, TABLES_BYTES),
        (Section::Sql, LITERALS_BYTES),
    ] {
        let found = image.section_bytes(section);
        assert_eq!(found, bytes.concat(), "`{section}`: {CHANGED}");
    }
    assert_eq!(read(&image).unwrap(), plans);
}

/// Every case of `T`: its number is its place in this list, and it is the
/// first byte. The number after the last is refused.
fn cases<T: for<'a> Wire<'a> + PartialEq + Debug>(all: &[T]) {
    for (n, case) in all.iter().enumerate() {
        let mut out = Vec::new();
        case.put(&mut out);
        assert_eq!(out[0] as usize, n, "{case:?}: {CHANGED}");
        let mut b = Bytes::new(&out);
        assert_eq!(T::get(&mut b).as_ref(), Ok(case));
        assert!(b.is_end(), "{case:?}");
    }
    let next = [all.len() as u8, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let refused = T::get(&mut Bytes::new(&next)).unwrap_err().to_string();
    assert!(refused.contains("stands for no"), "{refused}");
}

#[test]
fn the_cases_have_the_numbers_of_this_version() {
    let (f, k, l) = (FuncId(1), ConstId(1), LetId(1));
    let rows = Resolve {
        table: TABLE,
        find: f,
        statement: STATEMENT,
    };
    let lookup = || Lookup { key: CODEC, rows };
    let order = || Order {
        keys: [].into(),
        text: "".into(),
    };
    cases(&[Setting::Known(1i64), Setting::Startup(l)]);
    cases(&[DefaultValue::Constant(k), DefaultValue::Computed(f)]);
    cases(&[
        Content::Json(CODEC),
        Content::Html,
        Content::Text,
        Content::Bytes,
    ]);
    cases(&[Verb::Get, Verb::Post, Verb::Put, Verb::Patch, Verb::Delete]);
    cases(&[
        Isolation::Serializable,
        Isolation::RepeatableRead,
        Isolation::ReadCommitted,
    ]);
    cases(&[
        Shape::Leaf,
        Shape::Id(TABLE),
        Shape::List(1),
        Shape::Map { key: 1, value: 1 },
        Shape::Record([].into()),
        Shape::Enum([].into()),
        Shape::Error {
            name: "".into(),
            status: 1,
            fields: [].into(),
        },
        Shape::Program(CODEC),
    ]);
    cases(&[
        Presence::Required,
        Presence::Optional,
        Presence::Default(DefaultValue::Constant(k)),
    ]);
    cases(&[
        Check::Limit(Limit::Scale(1)),
        Check::Pattern(PatternId(1)),
        Check::Require {
            test: f,
            message: "".into(),
        },
    ]);
    cases(&[
        Limit::Range {
            low: None,
            high: None,
            below: false,
        },
        Limit::Count { low: 1, high: None },
        Limit::Scale(1),
    ]);
    cases(&[
        Number::Int(1),
        Number::Decimal(1),
        Number::Float(1),
        Number::Duration(1),
    ]);
    cases(&[
        Segment::Literal("".into()),
        Segment::Param(1),
        Segment::Rest(1),
    ]);
    cases(&[Guard::Require(f), Guard::Context(ContextId(1))]);
    cases(&[
        Source::Path(CODEC),
        Source::PathRest,
        Source::PathRow(lookup()),
        Source::Query(CODEC),
        Source::QueryRow(lookup()),
        Source::QueryRecord(CODEC),
        Source::Body(CODEC),
        Source::JsonBody,
        Source::RawBody,
        Source::LinkToken,
        Source::Connection,
    ]);
    cases(&[
        ResultRow::Empty,
        ResultRow::Html,
        ResultRow::Stream(Content::Html),
        ResultRow::Data(CODEC),
    ]);
    cases(&[
        When::Always,
        When::If {
            operand: 1,
            is: false,
        },
        When::Past,
        When::Enforced,
    ]);
    cases(&[
        Piece::Sql("".into()),
        Piece::Parameter(1),
        Piece::Alias(1),
        Piece::Splice {
            operand: 1,
            clause: Clause::Select,
        },
    ]);
    cases(&[
        Clause::Select,
        Clause::From,
        Clause::Where,
        Clause::Past,
        Clause::Order,
        Clause::Limit,
        Clause::Offset,
        Clause::Needs,
        Clause::Unlimited,
    ]);
    cases(&[
        Value::Operand(1),
        Value::Field {
            operand: 1,
            field: 1,
        },
        Value::Keys { step: 1, column: 1 },
        Value::Position(1),
        Value::PageSize,
        Value::Computed(f),
        Value::Limit(1),
        Value::Offset(1),
    ]);
    cases(&[
        ColumnType::Boolean,
        ColumnType::Bigint,
        ColumnType::Numeric { scale: None },
        ColumnType::DoublePrecision,
        ColumnType::Text,
        ColumnType::Bytea,
        ColumnType::Timestamptz,
        ColumnType::Date,
        ColumnType::Uuid,
        ColumnType::Jsonb,
    ]);
    cases(&[
        RowNode::Column {
            column: 1,
            ty: ty(1),
            stored: stored(ColumnType::Date),
        },
        RowNode::Record {
            ty: ty(1),
            fields: [].into(),
            present: None,
        },
        RowNode::Rows {
            ty: ty(1),
            step: 1,
            parent: 1,
            child: 1,
        },
    ]);
    cases(&[
        RowError::Forbidden,
        RowError::NotFound(TABLE),
        RowError::Conflict("".into()),
    ]);
    cases(&[
        Answer::Rows,
        Answer::First,
        Answer::One(None),
        Answer::Value,
        Answer::Affected,
        Answer::Done,
        Answer::Page {
            after: 1,
            size: 1,
            order: order(),
        },
        Answer::Batches {
            size: 1,
            order: order(),
        },
    ]);
    cases(&[
        MarkupPiece::Constant("".into()),
        MarkupPiece::Content {
            operand: 1,
            escape: Escape::Text,
            scale: None,
        },
        MarkupPiece::Attribute {
            name: "".into(),
            kind: AttributeKind::Flag,
            value: HoleValue::Operand(1),
            scale: None,
        },
        MarkupPiece::Deferred {
            component: f,
            name: "".into(),
            arguments: [].into(),
            fallback: None,
        },
    ]);
    cases(&[Escape::Text, Escape::Markup, Escape::Raw]);
    cases(&[
        AttributeKind::Address,
        AttributeKind::Action(Verb::Post),
        AttributeKind::Flag,
        AttributeKind::Class,
        AttributeKind::Plain,
        AttributeKind::Raw,
    ]);
    cases(&[HoleValue::Operand(1), HoleValue::Asset("".into())]);
    cases(&[SentAs::Path, SentAs::Query, SentAs::Fields, SentAs::Body]);
    cases(&[
        ClientAnswer::Nothing,
        ClientAnswer::Value(Content::Html),
        ClientAnswer::Stream(Content::Html),
    ]);
    cases(&[
        Every::Interval(1),
        Every::Cron(Cron {
            minutes: 1,
            hours: 1,
            days: 1,
            months: 1,
            weekdays: 1,
            either_day: false,
        }),
        Every::Startup(l),
    ]);
    cases(&[TableKey::Generated, TableKey::Declared(1)]);
    cases(&[StoredDefault::Constant("".into()), StoredDefault::Computed]);
    cases(&[
        ObjectKind::PrimaryKey,
        ObjectKind::Unique,
        ObjectKind::Foreign {
            table: TABLE,
            delete: OnDelete::Cascade,
        },
        ObjectKind::Index { automatic: false },
        ObjectKind::Cases,
        ObjectKind::Refined([].into()),
        ObjectKind::Require {
            number: 1,
            message: "".into(),
            condition: None,
        },
    ]);
    cases(&[OnDelete::Cascade, OnDelete::SetNull, OnDelete::Restrict]);
    cases(&[
        SqlPiece::Text("".into()),
        SqlPiece::Parameter(1),
        SqlPiece::Splice(None),
    ]);
    cases(&[
        SqlTerminal::All,
        SqlTerminal::First,
        SqlTerminal::One,
        SqlTerminal::Scalar,
        SqlTerminal::Run,
        SqlTerminal::Fragment,
    ]);
}
