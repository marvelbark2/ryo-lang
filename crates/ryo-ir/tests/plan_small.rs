//! Small plans that have a value of every type, and their bytes, for
//! `plan_format.rs` and `plan_damage.rs`. The bytes are written out by hand
//! from the notes of `ryo_ir::plan`. It has no tests of its own.
#![allow(dead_code)]

use ryo_base::Position;
use ryo_plan::client::{ClientAnswer, ClientPlan, EnvPlan, Sent, SentAs};
use ryo_plan::codec::{Case, Check, CodecPlan, Field, Limit, Node, Number, Presence, Shape};
use ryo_plan::common::{Content, DefaultValue, Isolation, Place, Setting, Signature, Ty, Verb};
use ryo_plan::id::{
    CodecId, ConstId, ContextId, EventId, FuncId, JobId, LetId, PatternId, ResultId, SqlId,
    StatementId, TableId, TypeId,
};
use ryo_plan::literal::{SqlColumn, SqlLiteral, SqlPiece, SqlTerminal, SqlType};
use ryo_plan::markup::{AttributeKind, Escape, HoleValue, MarkupPiece, MarkupPlan};
use ryo_plan::route::{
    Endpoint, ErrorPagePlan, Guard, Input, Invalid, Lookup, RateLimit, Resolve, ResultPlan,
    ResultRow, RoutePlan, Segment, SocketPlan, Source, Use,
};
use ryo_plan::statement::{
    Access, Answer, Clause, ColumnType, Fragment, Key, Order, Parameter, PartPlan, Piece, Refusal,
    RowError, RowNode, StatementPlan, Step, Stored, Value, When,
};
use ryo_plan::table::{
    Column, Object, ObjectKind, OnDelete, Policies, StoredDefault, Table, TableKey,
};
use ryo_plan::work::{
    Cron, EventPlan, Every, HandlerPlan, JobPlan, SchedulePlan, TopicPlan, WorkOptions,
};
use ryo_plan::{Counts, Plans};

/// How many of each thing the plans may name.
pub const COUNTS: Counts = Counts {
    types: 20,
    functions: 9,
    constants: 9,
    lets: 9,
    contexts: 9,
    patterns: 9,
};

/// Line `line`, column 9 of the file `a`: the bytes `1 a line 9`.
fn place(line: u32) -> Place {
    Place {
        file: "a".into(),
        at: Position::new(line, 9),
    }
}

pub fn ty(id: u32) -> Ty {
    let nullable = false;
    Ty {
        id: TypeId(id),
        nullable,
    }
}

fn signature<const P: usize, const R: usize>(
    params: [u32; P],
    results: [u32; R],
    waits: bool,
) -> Signature {
    Signature {
        params: params.map(ty).into(),
        results: results.map(ty).into(),
        waits,
    }
}

pub fn stored(column: ColumnType) -> Stored {
    Stored {
        column,
        array: false,
        json: None,
    }
}

fn sql(text: &str) -> Piece {
    Piece::Sql(text.into())
}

pub const TABLE: TableId = TableId(0);
pub const CODEC: CodecId = CodecId(0);
const RESULT: ResultId = ResultId(1);
pub const STATEMENT: StatementId = StatementId(2);

/// A codec program with a node of each shape but the last.
fn codec() -> CodecPlan {
    let node = |t, shape, checks: &[Check]| Node {
        ty: ty(t),
        shape,
        checks: checks.into(),
    };
    let range = |low, high, below| Check::Limit(Limit::Range { low, high, below });
    let field = |name: &str, field, node, presence| Field {
        name: name.into(),
        field,
        node,
        presence,
    };
    let count = Limit::Count {
        low: 1,
        high: Some(300),
    };
    let nullable = Node {
        ty: Ty {
            id: TypeId::INT,
            nullable: true,
        },
        shape: Shape::Leaf,
        checks: [range(Some(Number::Int(-1)), Some(Number::Int(5)), true)].into(),
    };
    let fields = [
        field("s", 0, 0, Presence::Required),
        field(
            "n",
            1,
            1,
            Presence::Default(DefaultValue::Constant(ConstId(3))),
        ),
        field("m", 2, 5, Presence::Optional),
    ];
    let computed = Presence::Default(DefaultValue::Computed(FuncId(5)));
    let error = Shape::Error {
        name: "E".into(),
        status: 404,
        fields: [field("x", 0, 9, computed)].into(),
    };
    let case = Case {
        name: "c".into(),
        fields: [].into(),
    };
    let test = Check::Require {
        test: FuncId(4),
        message: "no".into(),
    };
    let wide = Some(Number::Decimal(1 << 63));
    let half = Some(Number::Float(0x3fe0_0000_0000_0000));
    let minute = Some(Number::Duration(60));
    let scale = Check::Limit(Limit::Scale(2));
    let nodes = [
        node(
            4,
            Shape::Leaf,
            &[Check::Limit(count), Check::Pattern(PatternId(2))],
        ),
        nullable,
        node(2, Shape::Leaf, &[scale, range(None, wide, false)]),
        node(3, Shape::Leaf, &[range(half, None, false)]),
        node(8, Shape::Leaf, &[range(minute, None, false)]),
        node(13, Shape::List(0), &[]),
        node(14, Shape::Map { key: 0, value: 1 }, &[]),
        node(15, Shape::Id(TABLE), &[]),
        node(16, Shape::Enum([case].into()), &[]),
        node(17, Shape::Record(fields.into()), &[test]),
        node(18, error, &[]),
    ];
    CodecPlan {
        nodes: nodes.into(),
        place: place(1),
    }
}

const CODEC_BYTES: &[&[u8]] = &[
    b"\x01a\x01\x09",
    b"\x0b",
    b"\x04\0\0\x02\0\x01\x01\x01\xac\x02\x01\x02",
    b"\x01\x01\0\x01\0\0\x01\0\x01\x01\0\x0a\x01",
    b"\x02\0\0\x02\0\x02\x02\0\0\0\x01\x01\0\x01\0",
    b"\x03\0\0\x01\0\0\x01\x02\0\0\0\0\0\0\xe0\x3f\0\0",
    b"\x08\0\0\x01\0\0\x01\x03\x78\0\0",
    b"\x0d\0\x02\0\0",
    b"\x0e\0\x03\0\x01\0",
    b"\x0f\0\x01\0\0",
    b"\x10\0\x05\x01\x01c\0\0",
    b"\x11\0\x04\x03\x01s\0\0\0\x01n\x01\x01\x02\0\x03\x01m\x02\x05\x01\x01\x02\x04\x02no",
    b"\x12\0\x06\x01E\x94\x03\x01\x01x\0\x09\x02\x01\x05\0",
];

fn result() -> ResultPlan {
    ResultPlan {
        row: ResultRow::Data(CODEC),
        signature: signature([18], [13], false),
        place: place(2),
    }
}

const RESULT_BYTES: &[&[u8]] = &[b"\x01a\x02\x09", b"\x03\0"];

/// Two steps with one of nearly everything.
fn statement() -> StatementPlan {
    let fragment = |when, pieces: &[Piece]| Fragment {
        when,
        pieces: pieces.into(),
    };
    let parameter = |value, column| Parameter {
        value,
        stored: stored(column),
        field: None,
    };
    let splice = Piece::Splice {
        operand: 0,
        clause: Clause::Where,
    };
    let scaled = Stored {
        array: true,
        ..stored(ColumnType::Numeric { scale: Some(2) })
    };
    let json = Stored {
        array: true,
        json: Some(CODEC),
        ..stored(ColumnType::Jsonb)
    };
    let of_field = Value::Field {
        operand: 0,
        field: 6,
    };
    let first = Step {
        fragments: [
            fragment(
                When::Always,
                &[sql("a"), Piece::Parameter(0), Piece::Alias(1), splice],
            ),
            fragment(
                When::If {
                    operand: 1,
                    is: true,
                },
                &[sql("b")],
            ),
            fragment(When::Past, &[]),
            fragment(When::Enforced, &[]),
        ]
        .into(),
        parameters: [
            Parameter {
                value: Value::Operand(2),
                stored: scaled,
                field: Some("f".into()),
            },
            Parameter {
                value: of_field,
                stored: json,
                field: None,
            },
            parameter(Value::Position(0), ColumnType::Bigint),
            parameter(Value::PageSize, ColumnType::Bigint),
            parameter(Value::Computed(FuncId(3)), ColumnType::Text),
            parameter(Value::Limit(2), ColumnType::Bigint),
            parameter(Value::Offset(2), ColumnType::Bigint),
        ]
        .into(),
        rows: [
            RowNode::Column {
                column: 7,
                ty: Ty {
                    id: TypeId::INT,
                    nullable: true,
                },
                stored: stored(ColumnType::Bigint),
            },
            RowNode::Record {
                ty: ty(13),
                fields: [(0, 0)].into(),
                present: Some(8),
            },
            RowNode::Rows {
                ty: ty(14),
                step: 1,
                parent: 9,
                child: 10,
            },
        ]
        .into(),
        refusals: [
            Refusal {
                column: 11,
                error: RowError::Forbidden,
            },
            Refusal {
                column: 12,
                error: RowError::NotFound(TABLE),
            },
            Refusal {
                column: 13,
                error: RowError::Conflict("n".into()),
            },
        ]
        .into(),
    };
    let keys = Parameter {
        value: Value::Keys { step: 0, column: 9 },
        stored: Stored {
            array: true,
            ..stored(ColumnType::Uuid)
        },
        field: None,
    };
    let second = Step {
        fragments: [].into(),
        parameters: [keys].into(),
        rows: [RowNode::Column {
            column: 0,
            ty: ty(1),
            stored: stored(ColumnType::Bigint),
        }]
        .into(),
        refusals: [].into(),
    };
    StatementPlan {
        literal: None,
        steps: [first, second].into(),
        answer: Answer::Page {
            after: 3,
            size: 2,
            order: Order {
                keys: [(7, stored(ColumnType::Bigint))].into(),
                text: "t".into(),
            },
        },
        on: None,
        tables: [Access {
            table: TABLE,
            write: true,
        }]
        .into(),
        indexes: ["i".into()].into(),
        signature: signature([19, 0, 1, 4], [13, 14], true),
        place: place(3),
    }
}

const STATEMENT_BYTES: &[&[u8]] = &[
    b"\x01a\x03\x09",
    b"\0",
    b"\x02",
    // The first step: its fragments,
    b"\x04",
    b"\0\x04\0\x01a\x01\0\x02\x01\x03\0\x02",
    b"\x01\x01\x01\x01\0\x01b",
    b"\x02\0",
    b"\x03\0",
    // its parameters,
    b"\x07",
    b"\0\x02\x02\x01\x02\x01\0\x01\x01f",
    b"\x01\0\x06\x09\x01\x01\0\0",
    b"\x03\0\x01\0\0\0",
    b"\x04\x01\0\0\0",
    b"\x05\x03\x04\0\0\0",
    b"\x06\x02\x01\0\0\0",
    b"\x07\x02\x01\0\0\0",
    // its rows and its refusals.
    b"\x03",
    b"\0\x07\x01\x01\x01\0\0",
    b"\x01\x0d\0\x01\0\0\x01\x08",
    b"\x02\x0e\0\x01\x09\x0a",
    b"\x03\x0b\0\x0c\x01\0\x0d\x02\x01n",
    // The second.
    b"\0\x01\x02\0\x09\x08\x01\0\0\x01\0\0\x01\0\x01\0\0\0",
    // The answer, and what else there is.
    b"\x06\x03\x02\x01\x07\x01\0\0\x01t",
    b"\0",
    b"\x01\0\x01",
    b"\x01\x01i",
];

/// A route with each field another value.
fn route() -> RoutePlan {
    let rows = |find| Resolve {
        table: TABLE,
        find: FuncId(find),
        statement: STATEMENT,
    };
    let input = |name: &str, t, source, default| Input {
        name: name.into(),
        ty: ty(t),
        source,
        default,
    };
    let lookup = Lookup {
        key: CODEC,
        rows: rows(2),
    };
    let default = DefaultValue::Constant(ConstId(1));
    RoutePlan {
        verb: Verb::Put,
        endpoint: Endpoint {
            path: [
                Segment::Literal("a".into()),
                Segment::Param(0),
                Segment::Rest(1),
            ]
            .into(),
            host: Some(Setting::Known("h".into())),
            guards: [Guard::Require(FuncId(1)), Guard::Context(ContextId(2))].into(),
            inputs: [
                input("p", 1, Source::Path(CODEC), None),
                input("r", 13, Source::PathRest, None),
                input("w", 14, Source::QueryRow(lookup), Some(default)),
                input("b", 15, Source::Body(CODEC), None),
            ]
            .into(),
            ids: [rows(6)].into(),
            statements: [Use {
                plan: STATEMENT.into(),
                many: true,
            }]
            .into(),
            cors: Some(LetId(1)),
            timeout: Setting::Known(60),
            max_body: Setting::Startup(LetId(2)),
            rate_limit: Some(RateLimit {
                scope: "s".into(),
                keyed: true,
                value: LetId(3),
            }),
        },
        handler: FuncId(7),
        results: [RESULT].into(),
        safe: false,
        transaction: true,
        isolation: Setting::Known(Isolation::RepeatableRead),
        idempotent: false,
        cache: None,
        invalid: Some(Invalid {
            page: FuncId(8),
            inputs: [0, 1, 2, 3].into(),
        }),
        error_page: Some(FuncId(0)),
        middleware: [FuncId(3)].into(),
        place: place(4),
    }
}

const ROUTE_BYTES: &[&[u8]] = &[
    b"\x01a\x04\x09",
    b"\x02",
    // The endpoint: path, host, guards,
    b"\x03\0\x01a\x01\0\x02\x01",
    b"\x01\0\x01h",
    b"\x02\0\x01\x01\x02",
    // the inputs,
    b"\x04",
    b"\x01p\x01\0\0\0\0",
    b"\x01r\x0d\0\x01\0",
    b"\x01w\x0e\0\x04\0\0\x02\x02\x01\0\x01",
    b"\x01b\x0f\0\x06\0\0",
    // the ids, the statements,
    b"\x01\0\x06\x02",
    b"\x01\x02\x01",
    // and `cors`, `timeout`, `max_body`, the limit.
    b"\x01\x01\0\x78\x01\x02",
    b"\x01\x01s\x01\x03",
    // The rest of the route.
    b"\x07\x01\x01\0\x01\0\x01\0\0",
    b"\x01\x08\x04\0\x01\x02\x03\x01\0\x01\x03",
];

fn socket() -> SocketPlan {
    SocketPlan {
        endpoint: Endpoint {
            path: [Segment::Literal("w".into())].into(),
            host: None,
            guards: [].into(),
            inputs: [Input {
                name: "c".into(),
                ty: ty(19),
                source: Source::Connection,
                default: None,
            }]
            .into(),
            ids: [].into(),
            statements: [].into(),
            cors: None,
            timeout: Setting::Known(1),
            max_body: Setting::Known(2),
            rate_limit: None,
        },
        body: FuncId(2),
        incoming: Content::Json(CODEC),
        outgoing: Content::Bytes,
        message_ids: [Resolve {
            table: TABLE,
            find: FuncId(1),
            statement: STATEMENT,
        }]
        .into(),
        place: place(5),
    }
}

const SOCKET_BYTES: &[&[u8]] = &[
    b"\x01a\x05\x09",
    b"\x01\0\x01w\0\0\x01\x01c\x13\0\x0a\0\0\0\0\0\x02\0\x04\0",
    b"\x02\0\0\x03\x01\0\x01\x02",
];

fn part() -> PartPlan {
    let fragment = |when, pieces: &[Piece]| Fragment {
        when,
        pieces: pieces.into(),
    };
    PartPlan {
        base: Some(0),
        select: [].into(),
        from: [fragment(When::Always, &[sql("x")])].into(),
        filter: [fragment(When::Enforced, &[])].into(),
        keys: [Key {
            name: "k".into(),
            value: [Piece::Alias(0)].into(),
            stored: stored(ColumnType::Date),
            order: [sql("o")].into(),
            past: [sql("p")].into(),
            same: [sql("s")].into(),
        }]
        .into(),
        needs: [fragment(When::Always, &[sql("n")])].into(),
        limit: Some(1),
        offset: Some(2),
        parameters: [Parameter {
            value: Value::Operand(1),
            stored: stored(ColumnType::Bigint),
            field: None,
        }]
        .into(),
        tables: [Access {
            table: TABLE,
            write: false,
        }]
        .into(),
        indexes: ["j".into(), "l".into()].into(),
        signature: signature([19, 1, 1], [19], false),
        place: place(6),
    }
}

const PART_BYTES: &[&[u8]] = &[
    b"\x01a\x06\x09",
    b"\x01\0\0",
    b"\x01\0\x01\0\x01x",
    b"\x01\x03\0",
    b"\x01\x01k\x01\x02\0\x07\0\0\x01\0\x01o\x01\0\x01p\x01\0\x01s",
    b"\x01\0\x01\0\x01n",
    b"\x01\x01\x01\x02",
    b"\x01\0\x01\x01\0\0\0",
    b"\x01\0\0",
    b"\x02\x01j\x01l",
];

fn markup() -> MarkupPlan {
    let constant = |s: &str| MarkupPiece::Constant(s.into());
    let attribute = |name: &str, kind, value| MarkupPiece::Attribute {
        name: name.into(),
        kind,
        value,
        scale: None,
    };
    let action = AttributeKind::Action(Verb::Delete);
    let asset = HoleValue::Asset("x.css".into());
    MarkupPlan {
        pieces: [
            constant("<html"),
            attribute("h", action, HoleValue::Operand(0)),
            attribute("s", AttributeKind::Address, asset),
            constant(">"),
            MarkupPiece::Content {
                operand: 1,
                escape: Escape::Markup,
                scale: Some(2),
            },
            MarkupPiece::Deferred {
                component: FuncId(1),
                name: "D".into(),
                arguments: [0, 1].into(),
                fallback: Some(1),
            },
        ]
        .into(),
        document: true,
        signature: signature([4, 1], [10], false),
        place: place(7),
    }
}

const MARKUP_BYTES: &[&[u8]] = &[
    b"\x01a\x07\x09",
    b"\x06",
    b"\0\x05<html",
    b"\x02\x01h\x01\x04\0\0\0",
    b"\x02\x01s\0\x01\x05x.css\0",
    b"\0\x01>",
    b"\x01\x01\x01\x01\x02",
    b"\x03\x01\x01D\x02\0\x01\x01\x01",
    b"\x01",
];

fn env() -> EnvPlan {
    EnvPlan {
        name: "E".into(),
        shape: "int".into(),
        codec: CODEC,
        default: Some(DefaultValue::Constant(ConstId(2))),
        reader: "r".into(),
        signature: signature([], [1], false),
        place: place(8),
    }
}

const ENV_BYTES: &[&[u8]] = &[b"\x01a\x08\x09", b"\x01E\x03int\0\x01\0\x02\x01r"];

fn client() -> ClientPlan {
    let sent = |name: &str, to| Sent {
        name: name.into(),
        to,
        codec: CODEC,
    };
    ClientPlan {
        client: "c".into(),
        function: "f".into(),
        verb: Verb::Delete,
        path: [Segment::Param(0)].into(),
        sent: [sent("i", SentAs::Path), sent("q", SentAs::Fields)].into(),
        base: Setting::Startup(LetId(5)),
        auth: Some(LetId(6)),
        headers: [LetId(7)].into(),
        timeout: Setting::Known(3),
        retries: Setting::Known(4),
        idempotent: true,
        answer: ClientAnswer::Stream(Content::Bytes),
        signature: signature([1, 17], [19], true),
        place: place(9),
    }
}

const CLIENT_BYTES: &[&[u8]] = &[
    b"\x01a\x09\x09",
    b"\x01c\x01f\x04",
    b"\x01\x01\0",
    b"\x02\x01i\0\0\x01q\x02\0",
    b"\x01\x05\x01\x06\x01\x07",
    b"\0\x06\0\x08\x01\x02\x03",
];

fn job() -> JobPlan {
    JobPlan {
        name: "j".into(),
        function: FuncId(3),
        arguments: CODEC,
        options: WorkOptions {
            retries: Setting::Known(1),
            backoff: Setting::Known(2),
            timeout: Setting::Startup(LetId(0)),
            unique: Some(Setting::Known(5)),
            concurrency: None,
            queue: Setting::Known("q".into()),
            transaction: true,
            isolation: Setting::Startup(LetId(8)),
        },
        place: place(10),
    }
}

const JOB_BYTES: &[&[u8]] = &[
    b"\x01a\x0a\x09",
    b"\x01j\x03\0",
    b"\0\x02\0\x04\x01\0\x01\0\x0a\0\0\x01q\x01\x01\x08",
];

fn event() -> EventPlan {
    EventPlan {
        name: "e".into(),
        codec: CODEC,
        place: place(11),
    }
}

const EVENT_BYTES: &[&[u8]] = &[b"\x01a\x0b\x09", b"\x01e\0"];

fn handler() -> HandlerPlan {
    let nothing = Setting::Known(0);
    HandlerPlan {
        name: "h".into(),
        event: EventId(10),
        function: FuncId(4),
        options: WorkOptions {
            retries: nothing,
            backoff: nothing,
            timeout: nothing,
            unique: None,
            concurrency: Some(Setting::Startup(LetId(1))),
            queue: Setting::Startup(LetId(2)),
            transaction: false,
            isolation: Setting::Known(Isolation::ReadCommitted),
        },
        place: place(12),
    }
}

const HANDLER_BYTES: &[&[u8]] = &[
    b"\x01a\x0c\x09",
    b"\x01h\x0a\x04",
    b"\0\0\0\0\0\0\0\x01\x01\x01\x01\x02\0\0\x02",
];

fn schedule() -> SchedulePlan {
    SchedulePlan {
        job: JobId(9),
        every: Every::Cron(Cron {
            minutes: 1 | 1 << 59,
            hours: 2,
            days: 1 << 31,
            months: 1 << 12,
            weekdays: 1 << 6,
            either_day: true,
        }),
        place: place(13),
    }
}

const SCHEDULE_BYTES: &[&[u8]] = &[
    b"\x01a\x0d\x09",
    b"\x09\x01",
    b"\x81\x80\x80\x80\x80\x80\x80\x80\x08",
    b"\x02",
    b"\x80\x80\x80\x80\x08",
    b"\x80\x20\x40\x01",
];

fn topic() -> TopicPlan {
    TopicPlan {
        name: "t".into(),
        value: LetId(3),
        key: Some(CODEC),
        message: CODEC,
        place: place(14),
    }
}

const TOPIC_BYTES: &[&[u8]] = &[b"\x01a\x0e\x09", b"\x01t\x03\x01\0\0"];

fn error_page() -> ErrorPagePlan {
    ErrorPagePlan {
        path: ["x".into(), "y".into()].into(),
        page: FuncId(5),
        place: place(15),
    }
}

const ERROR_PAGE_BYTES: &[&[u8]] = &[b"\x01a\x0f\x09", b"\x02\x01x\x01y\x05"];

/// The last shape: another program.
fn program() -> CodecPlan {
    CodecPlan {
        nodes: [Node {
            ty: ty(18),
            shape: Shape::Program(CODEC),
            checks: [].into(),
        }]
        .into(),
        place: place(16),
    }
}

const PROGRAM_BYTES: &[&[u8]] = &[b"\x01a\x10\x09", b"\x01\x12\0\x07\0\0"];

/// A route that is safe: only such a one has a `cache`.
fn safe_route() -> RoutePlan {
    RoutePlan {
        verb: Verb::Get,
        endpoint: Endpoint {
            path: [].into(),
            inputs: [].into(),
            ..socket().endpoint
        },
        handler: FuncId(1),
        results: [].into(),
        safe: true,
        transaction: false,
        isolation: Setting::Known(Isolation::Serializable),
        idempotent: false,
        cache: Some(LetId(4)),
        invalid: None,
        error_page: None,
        middleware: [].into(),
        place: place(17),
    }
}

const SAFE_ROUTE_BYTES: &[&[u8]] = &[
    b"\x01a\x11\x09",
    b"\0",
    b"\0\0\0\0\0\0\0\0\x02\0\x04\0",
    b"\x01\0\x01\0\0\0\0\x01\x04",
    b"\0\0\0",
];

fn table() -> Table {
    let object = |name: &str, columns: &[u32], kind| Object {
        name: name.into(),
        columns: columns.into(),
        kind,
    };
    Table {
        name: "T".into(),
        stored: "ts".into(),
        key: TableKey::Generated,
        columns: [
            Column {
                name: "id".into(),
                stored: "id".into(),
                column: ColumnType::Uuid,
                nullable: false,
                default: None,
                shape: "id<T>".into(),
                cases: [].into(),
                patterns: [].into(),
                references: None,
            },
            Column {
                name: "c".into(),
                stored: "c_".into(),
                column: ColumnType::Numeric { scale: None },
                nullable: true,
                default: Some(StoredDefault::Constant("1".into())),
                shape: "dec".into(),
                cases: ["a".into()].into(),
                patterns: ["p".into()].into(),
                references: Some(TABLE),
            },
        ]
        .into(),
        objects: [
            object("pk", &[0], ObjectKind::PrimaryKey),
            object(
                "fk",
                &[1],
                ObjectKind::Foreign {
                    table: TABLE,
                    delete: OnDelete::SetNull,
                },
            ),
            object("ix", &[1], ObjectKind::Index { automatic: true }),
            object("rg", &[1], ObjectKind::Refined([Limit::Scale(1)].into())),
            object(
                "rq",
                &[0, 1],
                ObjectKind::Require {
                    number: 1,
                    message: "m".into(),
                    condition: Some("1".into()),
                },
            ),
        ]
        .into(),
        policies: Policies {
            read: true,
            write: false,
            create: true,
        },
        place: place(1),
    }
}

pub const TABLES_BYTES: &[&[u8]] = &[
    b"\x01",
    b"\x01a\x01\x09",
    b"\x01T\x02ts\0",
    b"\x02",
    b"\x02id\x02id\x08\0\0\x05id<T>\0\0\0",
    b"\x01c\x02c_\x02\0\x01\x01\0\x011\x03dec\x01\x01a\x01\x01p\x01\0",
    b"\x05",
    b"\x02pk\x01\0\0",
    b"\x02fk\x01\x01\x02\0\x01",
    b"\x02ix\x01\x01\x03\x01",
    b"\x02rg\x01\x01\x05\x01\x02\x01",
    b"\x02rq\x02\0\x01\x06\x01\x01m\x01\x011",
    b"\x01\0\x01",
];

fn literals() -> [SqlLiteral; 2] {
    let column = |name: &str, column, nullable| SqlColumn {
        name: name.into(),
        ty: SqlType {
            column,
            array: false,
            nullable,
        },
        required: !nullable,
    };
    [
        SqlLiteral {
            pieces: [
                SqlPiece::Text("s".into()),
                SqlPiece::Parameter(0),
                SqlPiece::Splice(None),
            ]
            .into(),
            parameters: [SqlType {
                column: ColumnType::Text,
                array: true,
                nullable: false,
            }]
            .into(),
            terminal: SqlTerminal::First,
            columns: [column("c", ColumnType::Boolean, true)].into(),
            sudo: true,
            database: Some("d".into()),
            place: place(1),
        },
        SqlLiteral {
            pieces: [SqlPiece::Splice(Some(SqlId(0)))].into(),
            parameters: [].into(),
            terminal: SqlTerminal::Scalar,
            columns: [column("", ColumnType::Bigint, false)].into(),
            sudo: false,
            database: None,
            place: place(2),
        },
    ]
}

pub const LITERALS_BYTES: &[&[u8]] = &[
    b"\x02",
    b"\x01a\x01\x09",
    b"\x03\0\x01s\x01\0\x02\0",
    b"\x01\x04\x01\0\x01\x01\x01c\0\0\x01\0\x01\x01\x01d",
    b"\x01a\x02\x09",
    b"\x01\x02\x01\0\0\x03\x01\0\x01\0\0\x01\0\0",
];

/// One of each kind, in an order in which ids can be told from kinds.
pub fn small() -> Plans {
    let mut plans = Plans::new();
    plans.add(codec());
    plans.add(result());
    plans.add(statement());
    plans.add(route());
    plans.add(socket());
    plans.add(part());
    plans.add(markup());
    plans.add(env());
    plans.add(client());
    plans.add(job());
    plans.add(event());
    plans.add(handler());
    plans.add(schedule());
    plans.add(topic());
    plans.add(error_page());
    plans.add(program());
    plans.add(safe_route());
    plans.add_table(table());
    for literal in literals() {
        plans.add_literal(literal);
    }
    plans
}

/// The number of the kind, and the bytes.
pub const SMALL: [(u32, &[&[u8]]); 17] = [
    (1, CODEC_BYTES),
    (4, RESULT_BYTES),
    (5, STATEMENT_BYTES),
    (2, ROUTE_BYTES),
    (3, SOCKET_BYTES),
    (6, PART_BYTES),
    (7, MARKUP_BYTES),
    (8, ENV_BYTES),
    (9, CLIENT_BYTES),
    (10, JOB_BYTES),
    (13, EVENT_BYTES),
    (11, HANDLER_BYTES),
    (12, SCHEDULE_BYTES),
    (14, TOPIC_BYTES),
    (15, ERROR_PAGE_BYTES),
    (1, PROGRAM_BYTES),
    (2, SAFE_ROUTE_BYTES),
];
