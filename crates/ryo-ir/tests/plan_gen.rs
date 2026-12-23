//! Generated plans: what goes into an image comes out of it, and what the
//! check refuses is refused in the same words, by whoever finds it.

#[path = "plan_image.rs"]
mod image;

use std::sync::atomic::{AtomicUsize, Ordering};

use image::{Raw, finished, with};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use ryo_base::Position;
use ryo_ir::image::{ImageErrorKind, Section};
use ryo_ir::plan::{read, write};
use ryo_plan::check::{Entry, Problem};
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
use ryo_plan::{Counts, Plan, PlanError, Plans};

const COUNTS: Counts = Counts {
    types: 16,
    functions: 5,
    constants: 4,
    lets: 3,
    contexts: 2,
    patterns: 1,
};

/// The plans that all others can name, and how many of the rest there are.
const CODECS: [u32; 2] = [0, 1];
const STATEMENTS: [u32; 1] = [2];
const RESULT: u32 = 3;
const EVENT: u32 = 4;
const JOB: u32 = 5;
const PLANS: u32 = 6;
const TABLES: u32 = 2;
const LITERALS: u32 = 3;

/// Makes values out of numbers. When there are no more numbers it goes on
/// with 0, which is the smallest value of each sort.
struct Dice<'n> {
    numbers: std::slice::Iter<'n, u32>,
    /// Whether an index or a name is wrong now and then.
    wrong: bool,
}

impl Dice<'_> {
    fn below(&mut self, n: u32) -> u32 {
        self.numbers.next().map_or(0, |x| x % n)
    }

    fn flag(&mut self) -> bool {
        self.below(2) == 1
    }

    fn slip(&mut self) -> bool {
        self.wrong && self.below(60) == 59
    }

    /// The number of one of `count` things.
    fn index(&mut self, count: u32) -> u32 {
        if self.slip() {
            [count, count + 1, 1 << 20, u32::MAX][self.below(4) as usize]
        } else {
            self.below(count.max(1))
        }
    }

    /// The number of one of these plans.
    fn plan(&mut self, right: &[u32]) -> u32 {
        if self.slip() {
            self.below(PLANS + 2)
        } else {
            right[self.below(right.len() as u32) as usize]
        }
    }

    fn maybe<T>(&mut self, one: impl FnOnce(&mut Self) -> T) -> Option<T> {
        self.flag().then(|| one(self))
    }

    fn list<T>(&mut self, most: u32, mut one: impl FnMut(&mut Self) -> T) -> Box<[T]> {
        (0..self.below(most + 1)).map(|_| one(self)).collect()
    }

    /// One of the cases of an enum.
    fn of<T: Clone>(&mut self, cases: &[T]) -> T {
        cases[self.below(cases.len() as u32) as usize].clone()
    }

    fn int(&mut self) -> i64 {
        match self.below(4) {
            0 => i64::from(self.below(300)),
            1 => -i64::from(self.below(300)),
            2 => self.of(&[i64::MIN, i64::MAX, 1 << 32]),
            _ => (u64::from(self.below(u32::MAX)) << 32) as i64,
        }
    }

    fn u32(&mut self) -> u32 {
        let most = self.of(&[200, 1 << 16, u32::MAX]);
        self.below(most)
    }

    /// A text that may be empty.
    fn words(&mut self) -> Box<str> {
        let words = ["", "a", "é \"q\"\n", "\u{1f333}", "select 1", "\0"];
        let n = self.below(3);
        (0..n).map(|_| self.of(&words)).collect::<String>().into()
    }

    /// A text that is not empty.
    fn name(&mut self) -> Box<str> {
        if self.slip() {
            return "".into();
        }
        format!("n{}", self.words()).into()
    }

    fn place(&mut self) -> Place {
        Place {
            file: self.name(),
            at: Position::new(self.u32(), self.u32()),
        }
    }

    fn func(&mut self) -> FuncId {
        FuncId(self.index(COUNTS.functions))
    }

    fn a_let(&mut self) -> LetId {
        LetId(self.index(COUNTS.lets))
    }

    fn codec(&mut self) -> CodecId {
        CodecId(self.plan(&CODECS))
    }

    fn table(&mut self) -> TableId {
        TableId(self.index(TABLES))
    }

    fn ty(&mut self) -> Ty {
        Ty {
            id: TypeId(self.index(COUNTS.types)),
            nullable: self.flag(),
        }
    }

    /// With this many operands at least, of which the first is a `bool`.
    fn signature(&mut self, operands: u32) -> Signature {
        let count = operands + self.below(3);
        let mut params: Vec<Ty> = (0..count).map(|_| self.ty()).collect();
        if let Some(first) = params.first_mut() {
            *first = Ty::of(TypeId::BOOL);
        }
        let most = if self.slip() { 4 } else { 2 };
        Signature {
            params: params.into(),
            results: self.list(most, Self::ty),
            waits: self.flag(),
        }
    }

    fn setting<T>(&mut self, known: impl FnOnce(&mut Self) -> T) -> Setting<T> {
        if self.flag() {
            Setting::Startup(self.a_let())
        } else {
            Setting::Known(known(self))
        }
    }

    fn default(&mut self) -> DefaultValue {
        if self.flag() {
            DefaultValue::Computed(self.func())
        } else {
            DefaultValue::Constant(ConstId(self.index(COUNTS.constants)))
        }
    }

    fn content(&mut self) -> Content {
        let codec = self.codec();
        self.of(&[
            Content::Html,
            Content::Text,
            Content::Bytes,
            Content::Json(codec),
        ])
    }

    fn verb(&mut self) -> Verb {
        self.of(&[Verb::Get, Verb::Post, Verb::Put, Verb::Patch, Verb::Delete])
    }

    fn isolation(&mut self) -> Setting<Isolation> {
        self.setting(|d| {
            d.of(&[
                Isolation::Serializable,
                Isolation::RepeatableRead,
                Isolation::ReadCommitted,
            ])
        })
    }
}

/// Codec programs.
impl Dice<'_> {
    fn number(&mut self) -> Number {
        let n = self.int();
        let bits = (n as u64).rotate_left(self.below(64));
        self.of(&[
            Number::Int(n),
            Number::Duration(n),
            Number::Float(bits),
            Number::Decimal(i128::from(n)),
            Number::Decimal(i128::from(n) << 64 | i128::from(bits)),
        ])
    }

    fn limit(&mut self) -> Limit {
        match self.below(3) {
            0 => Limit::Scale(self.below(256) as u8),
            1 => Limit::Count {
                low: self.int() as u64,
                high: self.maybe(|d| d.int() as u64),
            },
            _ => Limit::Range {
                low: self.maybe(Self::number),
                high: self.maybe(Self::number),
                below: self.flag(),
            },
        }
    }

    fn check(&mut self) -> Check {
        match self.below(3) {
            0 => Check::Limit(self.limit()),
            1 => Check::Pattern(PatternId(self.index(COUNTS.patterns))),
            _ => Check::Require {
                test: self.func(),
                message: self.words(),
            },
        }
    }

    /// Fields whose nodes are among the first `nodes`.
    fn fields(&mut self, nodes: u32) -> Box<[Field]> {
        self.list(3, |d| Field {
            name: d.name(),
            field: d.u32(),
            node: d.index(nodes),
            presence: match d.below(3) {
                0 => Presence::Required,
                1 => Presence::Optional,
                _ => Presence::Default(d.default()),
            },
        })
    }

    fn codec_plan(&mut self) -> CodecPlan {
        let count = 1 + self.below(6);
        let nodes = (0..count).map(|own| {
            // The first can name no other.
            let shape = match self.below(if own == 0 { 2 } else { 8 }) {
                0 => Shape::Leaf,
                1 => Shape::Id(self.table()),
                2 => Shape::Program(self.codec()),
                3 => Shape::List(self.index(own)),
                4 => Shape::Map {
                    key: self.index(own),
                    value: self.index(own),
                },
                5 => Shape::Record(self.fields(own)),
                6 => Shape::Enum(self.list(2, |d| Case {
                    name: d.name(),
                    fields: d.fields(own),
                })),
                _ => Shape::Error {
                    name: self.name(),
                    status: self.below(1 << 16) as u16,
                    fields: self.fields(own),
                },
            };
            Node {
                ty: self.ty(),
                shape,
                checks: self.list(2, Self::check),
            }
        });
        CodecPlan {
            nodes: nodes.collect(),
            place: self.place(),
        }
    }
}

/// What the web executes.
impl Dice<'_> {
    fn resolve(&mut self) -> Resolve {
        Resolve {
            table: self.table(),
            find: self.func(),
            statement: StatementId(self.plan(&STATEMENTS)),
        }
    }

    fn lookup(&mut self) -> Lookup {
        Lookup {
            key: self.codec(),
            rows: self.resolve(),
        }
    }

    /// Only a socket route has a connection.
    fn source(&mut self, is_socket: bool) -> Source {
        match self.below(11) {
            0 if is_socket || self.slip() => Source::Connection,
            1 => Source::Path(self.codec()),
            2 => Source::PathRest,
            3 => Source::PathRow(self.lookup()),
            4 => Source::Query(self.codec()),
            5 => Source::QueryRow(self.lookup()),
            6 => Source::QueryRecord(self.codec()),
            7 => Source::Body(self.codec()),
            8 => Source::JsonBody,
            9 => Source::RawBody,
            _ => Source::LinkToken,
        }
    }

    fn endpoint(&mut self, is_socket: bool) -> Endpoint {
        let mut has_rest = false;
        let inputs = self.list(4, |d| {
            let mut source = d.source(is_socket);
            // A path ends once.
            if source == Source::PathRest && std::mem::replace(&mut has_rest, true) {
                source = Source::RawBody;
            }
            Input {
                name: d.name(),
                ty: d.ty(),
                source,
                default: d.maybe(Self::default),
            }
        });
        // Those that come from the path stand in it, between other segments.
        let (mut path, mut rest) = (Vec::new(), None);
        for (n, input) in (0..).zip(&inputs) {
            if self.flag() {
                path.push(Segment::Literal(self.name()));
            }
            match input.source {
                _ if self.slip() => path.push(Segment::Param(self.index(4))),
                Source::Path(_) | Source::PathRow(_) => path.push(Segment::Param(n)),
                Source::PathRest if self.slip() => path.push(Segment::Rest(n)),
                Source::PathRest => rest = Some(Segment::Rest(n)),
                _ => {}
            }
        }
        path.extend(rest);
        Endpoint {
            path: path.into(),
            host: self.maybe(|d| d.setting(Self::name)),
            guards: self.list(3, |d| {
                if d.flag() {
                    Guard::Require(d.func())
                } else {
                    Guard::Context(ContextId(d.index(COUNTS.contexts)))
                }
            }),
            inputs,
            ids: self.list(2, Self::resolve),
            statements: self.list(3, |d| Use {
                plan: ryo_plan::id::PlanId(d.plan(&STATEMENTS)),
                many: d.flag(),
            }),
            cors: self.maybe(Self::a_let),
            timeout: self.setting(Self::int),
            max_body: self.setting(Self::int),
            rate_limit: self.maybe(|d| RateLimit {
                scope: d.name(),
                keyed: d.flag(),
                value: d.a_let(),
            }),
        }
    }

    fn route_plan(&mut self) -> RoutePlan {
        let endpoint = self.endpoint(false);
        let count = endpoint.inputs.len() as u32;
        RoutePlan {
            verb: self.verb(),
            handler: self.func(),
            results: self.list(3, |d| ResultId(d.plan(&[RESULT]))),
            safe: self.flag(),
            transaction: self.flag(),
            isolation: self.isolation(),
            idempotent: self.flag(),
            cache: self.maybe(Self::a_let),
            invalid: self.maybe(|d| Invalid {
                page: d.func(),
                inputs: d.list(count.min(2), |d| d.index(count)),
            }),
            error_page: self.maybe(Self::func),
            middleware: self.list(2, Self::func),
            place: self.place(),
            endpoint,
        }
    }

    fn socket_plan(&mut self) -> SocketPlan {
        SocketPlan {
            endpoint: self.endpoint(true),
            body: self.func(),
            incoming: self.content(),
            outgoing: self.content(),
            message_ids: self.list(2, Self::resolve),
            place: self.place(),
        }
    }

    fn result_plan(&mut self) -> ResultPlan {
        ResultPlan {
            row: match self.below(4) {
                0 => ResultRow::Empty,
                1 => ResultRow::Html,
                2 => ResultRow::Stream(self.content()),
                _ => ResultRow::Data(self.codec()),
            },
            signature: self.signature(1),
            place: self.place(),
        }
    }

    fn markup_plan(&mut self) -> MarkupPlan {
        let signature = self.signature(1);
        let operands = signature.params.len() as u32;
        let mut pieces = Vec::new();
        for _ in 0..self.below(5) {
            let after_text = matches!(pieces.last(), Some(MarkupPiece::Constant(_)));
            pieces.push(match self.below(4) {
                0 if !after_text || self.slip() => MarkupPiece::Constant(self.name()),
                1 => MarkupPiece::Attribute {
                    name: self.name(),
                    kind: {
                        let action = AttributeKind::Action(self.verb());
                        self.of(&[
                            AttributeKind::Address,
                            action,
                            AttributeKind::Flag,
                            AttributeKind::Class,
                            AttributeKind::Plain,
                            AttributeKind::Raw,
                        ])
                    },
                    value: if self.flag() {
                        HoleValue::Asset(self.name())
                    } else {
                        HoleValue::Operand(self.index(operands))
                    },
                    scale: self.maybe(|d| d.below(256) as u8),
                },
                2 => MarkupPiece::Deferred {
                    component: self.func(),
                    name: self.name(),
                    arguments: self.list(3, |d| d.index(operands)),
                    fallback: self.maybe(|d| d.index(operands)),
                },
                _ => MarkupPiece::Content {
                    operand: self.index(operands),
                    escape: self.of(&[Escape::Text, Escape::Markup, Escape::Raw]),
                    scale: self.maybe(|d| d.below(256) as u8),
                },
            });
        }
        MarkupPlan {
            pieces: pieces.into(),
            document: self.flag(),
            signature,
            place: self.place(),
        }
    }

    fn client_plan(&mut self) -> ClientPlan {
        let signature = self.signature(0);
        let cases = [SentAs::Path, SentAs::Query, SentAs::Fields, SentAs::Body];
        let sent = signature.params.iter().map(|_| Sent {
            name: self.name(),
            to: self.of(&cases),
            codec: self.codec(),
        });
        let sent: Box<[Sent]> = sent.collect();
        let named = (0..).zip(&sent).filter(|(_, s)| s.to == SentAs::Path);
        let sorts = [Segment::Param, Segment::Rest];
        let mut path: Vec<_> = named.map(|(n, _)| self.of(&sorts)(n)).collect();
        path.push(Segment::Literal(self.name()));
        ClientPlan {
            client: self.name(),
            function: self.name(),
            verb: self.verb(),
            path: path.into(),
            sent,
            base: self.setting(Self::words),
            auth: self.maybe(Self::a_let),
            headers: self.list(2, Self::a_let),
            timeout: self.setting(Self::int),
            retries: self.setting(Self::int),
            idempotent: self.flag(),
            answer: match self.below(3) {
                0 => ClientAnswer::Nothing,
                1 => ClientAnswer::Value(self.content()),
                _ => ClientAnswer::Stream(self.content()),
            },
            signature,
            place: self.place(),
        }
    }
}

/// What a step or a part can name.
#[derive(Clone, Copy)]
struct Scope {
    operands: u32,
    keys: u32,
    has_position: bool,
    is_page: bool,
    /// Whether a query gives the rows and what else the statement would have.
    takes_over: bool,
    /// Whether a select list may be put in: where it brings rows with it, and
    /// in a part, which has its own beside them.
    may_select: bool,
    /// How many columns the first step has.
    columns: u32,
    own: u32,
    steps: u32,
}

/// Statements.
impl Dice<'_> {
    fn column_type(&mut self) -> ColumnType {
        let scale = self.maybe(|d| d.below(256) as u8);
        self.of(&[
            ColumnType::Boolean,
            ColumnType::Bigint,
            ColumnType::Numeric { scale },
            ColumnType::DoublePrecision,
            ColumnType::Text,
            ColumnType::Bytea,
            ColumnType::Timestamptz,
            ColumnType::Date,
            ColumnType::Uuid,
            ColumnType::Jsonb,
        ])
    }

    fn stored(&mut self) -> Stored {
        let column = self.column_type();
        let has_codec = column == ColumnType::Jsonb || self.slip();
        Stored {
            column,
            array: self.flag(),
            json: self.maybe(Self::codec).filter(|_| has_codec),
        }
    }

    fn pieces(&mut self, parameters: u32, scope: Scope) -> Box<[Piece]> {
        let mut if_may = |may: bool, clause: Clause| match may || self.slip() {
            true => clause,
            false => Clause::From,
        };
        let select = if_may(scope.may_select, Clause::Select);
        let past = if_may(scope.has_position, Clause::Past);
        self.list(3, |d| match d.below(4) {
            1 if parameters > 0 => Piece::Parameter(d.index(parameters)),
            2 => Piece::Alias(d.u32()),
            3 => Piece::Splice {
                operand: d.index(scope.operands),
                clause: d.of(&[
                    select,
                    Clause::From,
                    Clause::Where,
                    past,
                    Clause::Order,
                    Clause::Limit,
                    Clause::Offset,
                    Clause::Needs,
                    Clause::Unlimited,
                ]),
            },
            _ => Piece::Sql(d.words()),
        })
    }

    fn fragments(&mut self, parameters: u32, scope: Scope) -> Box<[Fragment]> {
        self.list(3, |d| Fragment {
            when: match d.below(4) {
                // The first operand is a `bool`.
                1 => When::If {
                    operand: if d.slip() { 1 } else { 0 },
                    is: d.flag(),
                },
                2 if scope.has_position || d.slip() => When::Past,
                3 => When::Enforced,
                _ => When::Always,
            },
            pieces: d.pieces(parameters, scope),
        })
    }

    fn parameters(&mut self, scope: Scope) -> Box<[Parameter]> {
        self.list(4, |d| Parameter {
            value: match d.below(8) {
                1 => Value::Field {
                    operand: d.index(scope.operands),
                    field: d.u32(),
                },
                2 if scope.own > 0 => Value::Keys {
                    step: d.index(scope.own),
                    column: d.index(scope.columns),
                },
                3 if scope.keys > 0 => Value::Position(d.index(scope.keys)),
                4 if scope.is_page || d.slip() => Value::PageSize,
                5 => Value::Computed(d.func()),
                6 => Value::Limit(d.index(scope.operands)),
                7 => Value::Offset(d.index(scope.operands)),
                _ => Value::Operand(d.index(scope.operands)),
            },
            stored: d.stored(),
            field: d.maybe(Self::name),
        })
    }

    fn step(&mut self, scope: Scope) -> Step {
        let parameters = self.parameters(scope);
        if scope.takes_over {
            let mut fragments = self.fragments(parameters.len() as u32, scope).into_vec();
            fragments.push(Fragment::always([Piece::Splice {
                operand: self.index(scope.operands),
                clause: Clause::Select,
            }]));
            return Step {
                fragments: fragments.into(),
                parameters,
                rows: [].into(),
                refusals: [].into(),
            };
        }
        // Something is read by every step, so that any answer fits.
        let mut rows = vec![RowNode::Column {
            column: self.index(scope.columns),
            ty: self.ty(),
            stored: self.stored(),
        }];
        for own in 1..1 + self.below(3) {
            let ty = self.ty();
            let later = scope.steps - scope.own - 1;
            rows.push(match self.below(2) {
                1 if later > 0 => RowNode::Rows {
                    ty,
                    step: self.index(later).saturating_add(scope.own + 1),
                    parent: self.index(scope.columns),
                    child: self.u32(),
                },
                _ => RowNode::Record {
                    ty,
                    fields: self.list(3, |d| (d.u32(), d.index(own))),
                    present: self.maybe(|d| d.index(scope.columns)),
                },
            });
        }
        Step {
            fragments: self.fragments(parameters.len() as u32, scope),
            parameters,
            rows: rows.into(),
            refusals: self.list(2, |d| Refusal {
                column: d.index(scope.columns),
                error: match d.below(3) {
                    0 => RowError::Forbidden,
                    1 => RowError::NotFound(d.table()),
                    _ => RowError::Conflict(d.name()),
                },
            }),
        }
    }

    fn accesses(&mut self) -> Box<[Access]> {
        self.list(2, |d| Access {
            table: d.table(),
            write: d.flag(),
        })
    }

    fn statement_plan(&mut self) -> StatementPlan {
        let signature = self.signature(1);
        let operands = signature.params.len() as u32;
        let literal = self.maybe(|d| SqlId(d.index(LITERALS)));
        // Of a literal only the first column is named: a scalar has one.
        let columns = if literal.is_some() { 1 } else { 9 };
        let takes_over = self.flag();
        // Only a page has a cursor, which is signed for the names.
        let order = |d: &mut Self, is_page: bool| {
            if takes_over && !d.slip() {
                return Order::default();
            }
            let mut keys = d.list(1, |d| (d.index(columns), d.stored())).into_vec();
            keys.push((d.index(columns), d.stored()));
            Order {
                keys: keys.into(),
                text: if is_page { d.name() } else { d.words() },
            }
        };
        let answer = match self.below(8) {
            0 => Answer::Rows,
            1 => Answer::First,
            2 => Answer::One(self.maybe(Self::table)),
            3 => Answer::Value,
            4 => Answer::Affected,
            5 => Answer::Done,
            6 => Answer::Page {
                after: self.index(operands),
                size: self.index(operands),
                order: order(self, true),
            },
            _ => Answer::Batches {
                size: self.index(operands),
                order: order(self, false),
            },
        };
        let (keys, has_position, is_page) = match &answer {
            Answer::Page { order, .. } => (order.keys.len() as u32, true, true),
            Answer::Batches { order, .. } => (order.keys.len() as u32, true, false),
            _ => (0, false, false),
        };
        let steps = if takes_over { 1 } else { 1 + self.below(3) };
        let scope = |own| Scope {
            operands,
            keys,
            has_position,
            is_page,
            takes_over,
            may_select: takes_over,
            columns,
            own,
            steps,
        };
        StatementPlan {
            literal,
            steps: (0..steps).map(|own| self.step(scope(own))).collect(),
            answer,
            on: self.maybe(|d| d.index(operands)),
            tables: self.accesses(),
            indexes: self.list(2, Self::name),
            signature,
            place: self.place(),
        }
    }

    fn part_plan(&mut self) -> PartPlan {
        let signature = self.signature(1);
        let operands = signature.params.len() as u32;
        // One that goes on from another has what it wants. A first one has all
        // that a query needs, or is an `Sql` with its text alone.
        let base = self.maybe(|d| d.index(operands));
        let is_first = base.is_none();
        let is_sql = is_first && self.flag();
        let at_least = |least: u32, d: &mut Self| match is_sql && !d.slip() {
            true => 0,
            false => least + d.below(3 - least),
        };
        let least = u32::from(is_first);
        let (keys, steps) = (at_least(least, self), at_least(least, self));
        let scope = |own| Scope {
            operands,
            keys,
            has_position: true,
            is_page: false,
            takes_over: false,
            may_select: true,
            columns: 9,
            own,
            steps,
        };
        let parameters = self.parameters(scope(0));
        let count = parameters.len() as u32;
        let keys = (0..keys).map(|_| Key {
            name: self.name(),
            value: self.pieces(count, scope(0)),
            stored: self.stored(),
            order: self.pieces(count, scope(0)),
            past: self.pieces(count, scope(0)),
            same: self.pieces(count, scope(0)),
        });
        let keys = keys.collect();
        let mut from = self.fragments(count, scope(0));
        if is_first && !is_sql && from.is_empty() && !self.slip() {
            from = [Fragment::always(self.pieces(count, scope(0)))].into();
        }
        let has_more = !is_sql || self.slip();
        PartPlan {
            keys,
            base,
            select: (0..steps).map(|own| self.step(scope(own))).collect(),
            from,
            filter: match has_more {
                true => self.fragments(count, scope(0)),
                false => [].into(),
            },
            needs: match has_more {
                true => self.fragments(count, scope(0)),
                false => [].into(),
            },
            limit: self.maybe(|d| d.index(operands)).filter(|_| has_more),
            offset: self.maybe(|d| d.index(operands)).filter(|_| has_more),
            parameters,
            tables: self.accesses(),
            indexes: self.list(2, Self::name),
            signature,
            place: self.place(),
        }
    }
}

/// The rest.
impl Dice<'_> {
    fn options(&mut self) -> WorkOptions {
        WorkOptions {
            retries: self.setting(Self::int),
            backoff: self.setting(Self::int),
            timeout: self.setting(Self::int),
            unique: self.maybe(|d| d.setting(Self::int)),
            concurrency: self.maybe(|d| d.setting(Self::int)),
            queue: self.setting(Self::name),
            transaction: self.flag(),
            isolation: self.isolation(),
        }
    }

    /// Job `n` of its image.
    fn job_plan(&mut self, n: usize) -> JobPlan {
        let n = if self.slip() { 5 } else { n };
        JobPlan {
            name: format!("job{n}").into(),
            function: self.func(),
            arguments: self.codec(),
            options: self.options(),
            place: self.place(),
        }
    }

    fn handler_plan(&mut self, n: usize) -> HandlerPlan {
        let n = if self.slip() { 6 } else { n };
        HandlerPlan {
            name: format!("job{n}").into(),
            event: EventId(self.plan(&[EVENT])),
            function: self.func(),
            options: self.options(),
            place: self.place(),
        }
    }

    fn schedule_plan(&mut self) -> SchedulePlan {
        /// Some of the bits `low` to `high`, and one at least.
        fn bits(d: &mut Dice<'_>, low: u32, high: u32) -> u64 {
            let high = if d.slip() { high + 1 } else { high };
            let one = |d: &mut Dice<'_>| 1u64 << (low + d.below(high - low + 1));
            one(d) | one(d) | one(d)
        }
        SchedulePlan {
            job: JobId(self.plan(&[JOB])),
            every: match self.below(3) {
                0 => Every::Interval(self.int()),
                1 => Every::Startup(self.a_let()),
                _ => Every::Cron(Cron {
                    minutes: bits(self, 0, 59),
                    hours: bits(self, 0, 23) as u32,
                    days: bits(self, 1, 30) as u32,
                    months: bits(self, 1, 12) as u16,
                    weekdays: bits(self, 0, 6) as u8,
                    either_day: self.flag(),
                }),
            },
            place: self.place(),
        }
    }

    fn event_plan(&mut self) -> EventPlan {
        EventPlan {
            name: self.name(),
            codec: self.codec(),
            place: self.place(),
        }
    }

    fn topic_plan(&mut self) -> TopicPlan {
        TopicPlan {
            name: self.name(),
            value: self.a_let(),
            key: self.maybe(Self::codec),
            message: self.codec(),
            place: self.place(),
        }
    }

    fn error_page_plan(&mut self) -> ErrorPagePlan {
        ErrorPagePlan {
            path: self.list(3, Self::name),
            page: self.func(),
            place: self.place(),
        }
    }

    fn env_plan(&mut self) -> EnvPlan {
        let default = self.maybe(|d| {
            if d.slip() {
                DefaultValue::Computed(d.func())
            } else {
                DefaultValue::Constant(ConstId(d.index(COUNTS.constants)))
            }
        });
        EnvPlan {
            name: self.name(),
            shape: self.words(),
            codec: self.codec(),
            default,
            reader: self.name(),
            signature: self.signature(0),
            place: self.place(),
        }
    }

    /// The table `name`, which begins with its generated key or has another.
    fn a_table(&mut self, name: &str) -> Table {
        let column = |d: &mut Self, column| Column {
            name: d.name(),
            stored: d.name(),
            column,
            nullable: d.flag(),
            default: d.maybe(|d| {
                d.maybe(Self::words)
                    .map_or(StoredDefault::Computed, StoredDefault::Constant)
            }),
            shape: d.words(),
            cases: d.list(2, Self::name),
            patterns: d.list(2, Self::words),
            references: d.maybe(Self::table),
        };
        let mut columns = vec![column(self, ColumnType::Uuid)];
        for _ in 0..self.below(3) {
            let ty = self.column_type();
            columns.push(column(self, ty));
        }
        let count = columns.len() as u32;
        Table {
            name: name.into(),
            stored: self.name(),
            key: if self.flag() {
                TableKey::Declared(self.index(count))
            } else {
                TableKey::Generated
            },
            columns: columns.into(),
            objects: self.list(4, |d| Object {
                name: d.name(),
                columns: d.list(3, |d| d.index(count)),
                kind: match d.below(7) {
                    0 => ObjectKind::PrimaryKey,
                    1 => ObjectKind::Unique,
                    2 => ObjectKind::Foreign {
                        table: d.table(),
                        delete: d.of(&[OnDelete::Cascade, OnDelete::SetNull, OnDelete::Restrict]),
                    },
                    3 => ObjectKind::Index {
                        automatic: d.flag(),
                    },
                    4 => ObjectKind::Cases,
                    5 => ObjectKind::Refined(d.list(2, Self::limit)),
                    _ => ObjectKind::Require {
                        number: if d.slip() { 0 } else { 1 + d.below(200) },
                        message: d.words(),
                        condition: d.maybe(Self::words),
                    },
                },
            }),
            policies: Policies {
                read: self.flag(),
                write: self.flag(),
                create: self.flag(),
            },
            place: self.place(),
        }
    }

    /// Literal `n`, which can have the ones before it inside.
    fn a_literal(&mut self, n: u32) -> SqlLiteral {
        let sql_type = |d: &mut Self| SqlType {
            column: d.column_type(),
            array: d.flag(),
            nullable: d.flag(),
        };
        let parameters = self.list(3, sql_type);
        let is_scalar = self.flag();
        let columns = if is_scalar { 1 } else { 2 + self.below(2) };
        SqlLiteral {
            pieces: self.list(4, |d| match d.below(3) {
                1 if !parameters.is_empty() => {
                    SqlPiece::Parameter(d.index(parameters.len() as u32))
                }
                2 if d.slip() => SqlPiece::Splice(Some(SqlId(n))),
                2 if n > 0 => SqlPiece::Splice(d.maybe(|d| SqlId(d.index(n)))),
                _ => SqlPiece::Text(d.words()),
            }),
            terminal: if is_scalar {
                SqlTerminal::Scalar
            } else {
                self.of(&[
                    SqlTerminal::All,
                    SqlTerminal::First,
                    SqlTerminal::One,
                    SqlTerminal::Run,
                    SqlTerminal::Fragment,
                ])
            },
            columns: (0..columns)
                .map(|_| SqlColumn {
                    name: if is_scalar { "".into() } else { self.name() },
                    ty: sql_type(self),
                })
                .collect(),
            sudo: self.flag(),
            database: self.maybe(Self::name),
            parameters,
            place: self.place(),
        }
    }

    fn any_plan(&mut self, n: usize) -> Plan {
        match self.below(15) {
            0 => self.codec_plan().into(),
            1 => self.route_plan().into(),
            2 => self.socket_plan().into(),
            3 => self.result_plan().into(),
            4 => self.statement_plan().into(),
            5 => self.part_plan().into(),
            6 => self.markup_plan().into(),
            7 => self.env_plan().into(),
            8 => self.client_plan().into(),
            9 => self.job_plan(n).into(),
            10 => self.handler_plan(n).into(),
            11 => self.schedule_plan().into(),
            12 => self.event_plan().into(),
            13 => self.topic_plan().into(),
            _ => self.error_page_plan().into(),
        }
    }

    fn plans(&mut self, count: usize) -> Plans {
        let mut plans = Plans::new();
        // These come first, and name no program but the first.
        let leaf = CodecPlan {
            nodes: [Node {
                ty: Ty::of(TypeId::STR),
                shape: Shape::Leaf,
                checks: [].into(),
            }]
            .into(),
            place: self.place(),
        };
        plans.add(leaf.clone());
        plans.add(leaf);
        plans.add(self.statement_plan());
        plans.add(self.result_plan());
        plans.add(self.event_plan());
        plans.add(self.job_plan(5));
        assert_eq!(plans.len() as u32, PLANS);
        for n in plans.len()..plans.len() + count {
            plans.add(self.any_plan(n));
        }
        for name in ["A", "B"] {
            plans.add_table(self.a_table(name));
        }
        for n in 0..LITERALS {
            plans.add_literal(self.a_literal(n));
        }
        plans
    }
}

/// Runs `one` for generated plans, on four threads. Each is a few small
/// plans, so this takes seconds, also without optimisation.
fn for_each_plans(wrong: bool, one: impl Fn(&Plans) + Sync) {
    let numbers = (vec(any::<u32>(), 0..1200), 1usize..5);
    let run = || {
        let config = Config {
            failure_persistence: None,
            ..Config::default()
        };
        let result = TestRunner::new(config).run(&numbers, |(numbers, count)| {
            let mut dice = Dice {
                numbers: numbers.iter(),
                wrong,
            };
            one(&dice.plans(count));
            Ok(())
        });
        if let Err(e) = result {
            panic!("{e}");
        }
    };
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(run);
        }
    });
}

#[test]
fn what_is_right_comes_out_as_it_went_in() {
    let kinds = AtomicUsize::new(0);
    for_each_plans(false, |plans| {
        assert_eq!(plans.check(&COUNTS), Ok(()));
        let mut b = with(&COUNTS);
        write(plans, &mut b).unwrap();
        let image = finished(b);
        let back = read(&image).unwrap();
        assert_eq!(back, *plans);
        assert_eq!(back.to_string(), plans.to_string());
        assert_eq!(Raw::written(&back, &COUNTS), Raw::of(&image));
        for (_, plan) in plans.iter() {
            kinds.fetch_or(1 << plan.kind() as u32, Ordering::Relaxed);
        }
    });
    // There was one of each kind.
    assert_eq!(kinds.into_inner(), (1 << 16) - 2);
}

/// What the check says, in the words of an image.
fn in_words_of_an_image(e: PlanError) -> (Section, u32, ImageErrorKind) {
    let (section, entry) = match e.entry {
        Entry::Plan(p) => (Section::Plans, p.0),
        Entry::Table(t) => (Section::Tables, t.0),
        Entry::Literal(s) => (Section::Sql, s.0),
    };
    let kind = match e.problem {
        Problem::Index { what, found } => ImageErrorKind::Index { what, found },
        Problem::Rule(what) => ImageErrorKind::Structure(what),
    };
    (section, entry, kind)
}

#[test]
fn what_is_wrong_is_refused_as_the_check_does() {
    let (right, unwritten, unread) = Default::default();
    let add = |to: &AtomicUsize| to.fetch_add(1, Ordering::Relaxed);
    let most = Counts {
        types: u32::MAX,
        functions: u32::MAX,
        constants: u32::MAX,
        lets: u32::MAX,
        contexts: u32::MAX,
        patterns: u32::MAX,
    };
    for_each_plans(true, |plans| {
        let found = plans.check(&COUNTS).map_err(in_words_of_an_image);
        let mut b = with(&COUNTS);
        if let Err(e) = write(plans, &mut b) {
            let anywhere = plans.check(&most).map_err(in_words_of_an_image);
            assert_eq!(anywhere, Err((e.section, e.entry, e.kind)));
            assert!(found.is_err());
            add(&unwritten);
            return;
        }
        // The image itself knows how many types there are.
        let Ok(image) = b.finish() else {
            let kind = found.unwrap_err().2;
            assert!(matches!(kind, ImageErrorKind::Index { .. }), "{kind}");
            return;
        };
        match read(&image) {
            Ok(back) => {
                assert_eq!(found, Ok(()));
                assert_eq!(back, *plans);
                add(&right);
            }
            Err(e) => {
                let (section, entry) = (e.section.unwrap(), e.entry.unwrap());
                assert_eq!(found, Err((section, entry, e.kind)));
                assert_eq!(e.at, 0);
                add(&unread);
            }
        }
    });
    let counts = [right, unwritten, unread].map(AtomicUsize::into_inner);
    assert!(counts.iter().all(|n| *n > 20), "{counts:?}");
}
