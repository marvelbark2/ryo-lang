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
/// The one of the two tables that has a read policy. The program
/// [`WITH_AN_ID`] has an `id` of it, so whoever reads that has to resolve it.
const WITH_A_POLICY: TableId = TableId(0);
const WITH_AN_ID: CodecId = CodecId(1);

/// What the literals are for, and how many columns they have at least. Those
/// after the first six name a database.
const LITERALS: [(SqlTerminal, u32); 8] = [
    (SqlTerminal::Fragment, 0),
    (SqlTerminal::All, 2),
    (SqlTerminal::First, 2),
    (SqlTerminal::One, 2),
    (SqlTerminal::Scalar, 1),
    (SqlTerminal::Run, 0),
    (SqlTerminal::All, 2),
    (SqlTerminal::Run, 0),
];
const WITH_A_DATABASE: u32 = 6;

/// The operands of a statement and of a part that the rules say more of.
const BOOL: u32 = 0;
const INT: u32 = 1;
const STR: u32 = 2;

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
        self.wrong && self.below(120) == 119
    }

    /// `right`, but for a slip.
    fn is(&mut self, right: bool) -> bool {
        right != self.slip()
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

    /// The name of thing `n` of several that have names of their own: what
    /// `name` gives does not begin with a digit.
    fn own_name(&mut self, n: usize) -> Box<str> {
        let n = if self.slip() { 0 } else { n };
        format!("{n}{}", self.name()).into()
    }

    /// Digits after the point.
    fn scale(&mut self) -> u8 {
        let most = if self.slip() { 256 } else { 19 };
        self.below(most) as u8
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

    /// With this many operands at least, the first of which are as [`BOOL`],
    /// [`INT`] and [`STR`] say.
    fn signature(&mut self, operands: u32) -> Signature {
        let count = operands + self.below(3);
        let mut params: Vec<Ty> = (0..count).map(|_| self.ty()).collect();
        for (n, param) in (0..).zip(&mut params) {
            match n {
                BOOL => *param = Ty::of(TypeId::BOOL),
                INT => *param = Ty::of(TypeId::INT),
                // A cursor can be null.
                STR => param.id = TypeId::STR,
                _ => {}
            }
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

    /// JSON, bytes, or one of these.
    fn content(&mut self, others: &[Content]) -> Content {
        let codec = self.codec();
        if self.slip() {
            return self.of(&[Content::Html, Content::Text]);
        }
        let all = [&[Content::Json(codec), Content::Bytes], others].concat();
        self.of(&all)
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
            0 => Limit::Scale(self.scale()),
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
        let mut names = 0..;
        self.list(3, |d| Field {
            name: d.own_name(names.next().unwrap()),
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
                6 => {
                    let mut names = 0..;
                    Shape::Enum(self.list(2, |d| Case {
                        name: d.own_name(names.next().unwrap()),
                        fields: d.fields(own),
                    }))
                }
                _ => Shape::Error {
                    name: self.name(),
                    status: match self.slip() {
                        true => self.below(1 << 16) as u16,
                        false => 400 + self.below(200) as u16,
                    },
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

    /// The record or the body that a route can have.
    fn record_or_body(&mut self) -> Source {
        match self.below(4) {
            0 => Source::QueryRecord(self.codec()),
            1 => Source::Body(self.codec()),
            2 => Source::JsonBody,
            _ => Source::RawBody,
        }
    }

    /// What resolves the `id`s that these programs read.
    fn ids(&mut self, programs: impl IntoIterator<Item = CodecId>) -> Box<[Resolve]> {
        if self.slip() {
            return self.list(2, Self::resolve);
        }
        let has_one = programs.into_iter().any(|c| c == WITH_AN_ID);
        // One that no program here asks for does no harm.
        let table = (has_one || self.flag()).then_some(WITH_A_POLICY);
        let resolve = table.map(|table| Resolve {
            table,
            ..self.resolve()
        });
        resolve.into_iter().collect()
    }

    /// With these inputs, and some that every route can have.
    fn endpoint(&mut self, own: impl IntoIterator<Item = Source>) -> Endpoint {
        let mut has_rest = false;
        let mut sources: Vec<Source> = self
            .list(3, |d| match d.below(6) {
                // A path ends once.
                1 if !std::mem::replace(&mut has_rest, true) => Source::PathRest,
                2 => Source::PathRow(d.lookup()),
                3 => Source::Query(d.codec()),
                4 => Source::QueryRow(d.lookup()),
                5 => Source::LinkToken,
                _ => Source::Path(d.codec()),
            })
            .into();
        for source in own {
            let at = self.below(sources.len() as u32 + 1) as usize;
            sources.insert(at, source);
        }
        let inputs: Box<[Input]> = sources
            .into_iter()
            .enumerate()
            .map(|(n, source)| Input {
                name: self.own_name(n),
                ty: self.ty(),
                source,
                default: self.maybe(Self::default),
            })
            .collect();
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
        match (path.last_mut(), rest) {
            (_, Some(rest)) => path.push(rest),
            // One with a program can be the rest as well.
            (Some(last), None) => {
                if let Segment::Param(n) = *last
                    && let Some(Source::Path(_)) = inputs.get(n as usize).map(|i| i.source)
                    && self.flag()
                {
                    *last = Segment::Rest(n);
                }
            }
            (None, None) => {}
        }
        let programs = inputs.iter().filter_map(|i| match i.source {
            Source::Path(c) | Source::Query(c) | Source::QueryRecord(c) | Source::Body(c) => {
                Some(c)
            }
            _ => None,
        });
        let ids = self.ids(programs);
        let mut guards = self.list(3, |d| match d.flag() {
            true => Guard::Require(d.func()),
            false => Guard::Context(ContextId(d.index(COUNTS.contexts))),
        });
        if !self.slip() {
            guards.sort_by_key(|g| matches!(g, Guard::Context(_)));
        }
        Endpoint {
            path: path.into(),
            host: self.maybe(|d| d.setting(Self::name)),
            guards,
            inputs,
            ids,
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
        let verb = self.verb();
        let is_get = verb == Verb::Get;
        let safe = self.flag() && self.is(is_get);
        let transaction = self.flag() && self.is(!safe);
        let own = self.maybe(Self::record_or_body);
        let own = own.filter(|source| {
            self.is(match source {
                Source::QueryRecord(_) => is_get,
                Source::Body(_) => !is_get,
                Source::JsonBody => !safe,
                _ => !safe && !transaction,
            })
        });
        let has_record = matches!(own, Some(Source::QueryRecord(_) | Source::Body(_)));
        // A second one, or what only a socket route has.
        let more = self.slip().then(|| match self.flag() {
            true => self.record_or_body(),
            false => Source::Connection,
        });
        let endpoint = self.endpoint(own.into_iter().chain(more));
        let count = endpoint.inputs.len() as u32;
        RoutePlan {
            verb,
            handler: self.func(),
            results: self.list(3, |d| ResultId(d.plan(&[RESULT]))),
            safe,
            transaction,
            isolation: self.isolation(),
            idempotent: self.flag() && self.is(!safe),
            cache: self.maybe(Self::a_let).filter(|_| self.is(safe)),
            invalid: self
                .maybe(|d| Invalid {
                    page: d.func(),
                    inputs: match d.slip() {
                        true => d.list(2, |d| d.index(count)),
                        false => (0..count).collect(),
                    },
                })
                .filter(|_| self.is(has_record)),
            error_page: self.maybe(Self::func),
            middleware: self.list(2, Self::func),
            place: self.place(),
            endpoint,
        }
    }

    fn socket_plan(&mut self) -> SocketPlan {
        let record = self.maybe(|d| Source::QueryRecord(d.codec()));
        let body = self.slip().then(|| self.record_or_body());
        let connection = (!self.slip()).then_some(Source::Connection);
        let own = [record, body, connection].into_iter().flatten();
        let endpoint = self.endpoint(own);
        let incoming = self.content(&[]);
        let program = match incoming {
            Content::Json(codec) => Some(codec),
            _ => None,
        };
        SocketPlan {
            endpoint,
            body: self.func(),
            incoming,
            outgoing: self.content(&[]),
            message_ids: self.ids(program),
            place: self.place(),
        }
    }

    fn result_plan(&mut self) -> ResultPlan {
        ResultPlan {
            row: match self.below(4) {
                0 => ResultRow::Empty,
                1 => ResultRow::Html,
                2 => ResultRow::Stream(self.content(&[Content::Html])),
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
        // No name begins as the tag of a document does.
        let document = self.flag();
        if document {
            for _ in 0..self.below(2) {
                pieces.push(MarkupPiece::Content {
                    operand: self.index(operands),
                    escape: Escape::Markup,
                    scale: None,
                });
            }
            let first = self.of(&["<html", "<html>", "<html lang=\"en\">"]);
            pieces.push(MarkupPiece::Constant(first.into()));
        }
        for _ in 0..self.below(5) {
            let after_text = matches!(pieces.last(), Some(MarkupPiece::Constant(_)));
            pieces.push(match self.below(4) {
                0 if !after_text || self.slip() => MarkupPiece::Constant(self.name()),
                1 => {
                    let verb = match self.slip() {
                        true => self.verb(),
                        false => self.of(&[Verb::Put, Verb::Patch, Verb::Delete]),
                    };
                    let kind = self.of(&[
                        AttributeKind::Address,
                        AttributeKind::Action(verb),
                        AttributeKind::Flag,
                        AttributeKind::Class,
                        AttributeKind::Plain,
                        AttributeKind::Raw,
                    ]);
                    let is_address =
                        matches!(kind, AttributeKind::Address | AttributeKind::Action(_));
                    MarkupPiece::Attribute {
                        name: self.name(),
                        kind,
                        value: if self.flag() && self.is(is_address) {
                            HoleValue::Asset(self.name())
                        } else {
                            HoleValue::Operand(self.index(operands))
                        },
                        scale: self.maybe(Self::scale),
                    }
                }
                2 => MarkupPiece::Deferred {
                    component: self.func(),
                    name: self.name(),
                    arguments: self.list(3, |d| d.index(operands)),
                    fallback: self.maybe(|d| d.index(operands)),
                },
                _ => MarkupPiece::Content {
                    operand: self.index(operands),
                    escape: self.of(&[Escape::Text, Escape::Markup, Escape::Raw]),
                    scale: self.maybe(Self::scale),
                },
            });
        }
        MarkupPlan {
            pieces: pieces.into(),
            document: self.is(document),
            signature,
            place: self.place(),
        }
    }

    /// Function `n` of its image.
    fn client_plan(&mut self, n: usize) -> ClientPlan {
        let signature = self.signature(0);
        let verb = self.verb();
        let has_body = matches!(verb, Verb::Post | Verb::Put | Verb::Patch);
        let mut has_one = false;
        let sent = (0..signature.params.len()).map(|n| Sent {
            name: self.own_name(n),
            to: match self.below(4) {
                1 => SentAs::Query,
                2 if self.is(!has_body) => SentAs::Fields,
                3 if self.is(has_body) && self.is(!std::mem::replace(&mut has_one, true)) => {
                    SentAs::Body
                }
                _ => SentAs::Path,
            },
            codec: self.codec(),
        });
        let sent: Box<[Sent]> = sent.collect();
        let named = (0..).zip(&sent).filter(|(_, s)| s.to == SentAs::Path);
        let mut path: Vec<_> = named.map(|(n, _)| Segment::Param(n)).collect();
        // One value can stand there twice, and the last can be the rest.
        let first = path.first().cloned();
        path.extend(first.filter(|_| self.flag()));
        path.insert(0, Segment::Literal(self.name()));
        if let Some(Segment::Param(n)) = path.last()
            && self.flag()
        {
            let rest = Segment::Rest(*n);
            let last = path.len() - 1;
            path[last] = rest;
        }
        if self.slip() {
            path.push(Segment::Literal(self.name()));
        }
        let idempotent = self.flag();
        let may_retry = idempotent || !matches!(verb, Verb::Post | Verb::Patch);
        let retries = self.setting(Self::int);
        ClientPlan {
            client: self.name(),
            function: self.own_name(n),
            verb,
            path: path.into(),
            sent,
            base: self.setting(Self::words),
            auth: self.maybe(Self::a_let),
            headers: self.list(2, Self::a_let),
            timeout: self.setting(Self::int),
            retries: match self.is(may_retry) {
                true => retries,
                false => Setting::Known(0),
            },
            idempotent,
            answer: match self.below(3) {
                0 => ClientAnswer::Nothing,
                1 => ClientAnswer::Value(self.content(&[Content::Text])),
                _ => ClientAnswer::Stream(self.content(&[])),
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
    /// Whether there are fragments for a later page.
    has_past: bool,
    is_page: bool,
    /// Whether a query gives the rows and what else the statement would have.
    takes_over: bool,
    splices: Splices,
    /// Whether it runs a literal.
    is_sql: bool,
    /// How many columns the first step has.
    columns: u32,
    own: u32,
    steps: u32,
}

#[derive(Clone, Copy)]
enum Splices {
    None,
    /// The texts of any operands.
    Text,
    /// All clauses of this operand but the select list.
    Of(u32),
}

/// Statements.
impl Dice<'_> {
    fn column_type(&mut self) -> ColumnType {
        let scale = self.maybe(Self::scale);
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
        let has_codec = self.is(column == ColumnType::Jsonb);
        Stored {
            column,
            array: self.flag(),
            json: has_codec.then(|| self.codec()),
        }
    }

    /// The operand that says how many rows there are to be.
    fn count_of_rows(&mut self, operands: u32) -> u32 {
        match self.slip() {
            true => self.index(operands),
            false => INT,
        }
    }

    /// A clause that a query gives, or not this one.
    fn splice(&mut self, is_past: bool, scope: Scope) -> Option<Piece> {
        let mut clauses = vec![
            Clause::From,
            Clause::Where,
            Clause::Order,
            Clause::Limit,
            Clause::Offset,
            Clause::Needs,
            Clause::Unlimited,
        ];
        if self.is(is_past) {
            clauses.push(Clause::Past);
        }
        if self.slip() {
            clauses.push(Clause::Select);
        }
        let any = Piece::Splice {
            operand: self.index(scope.operands),
            clause: self.of(&clauses),
        };
        match scope.splices {
            _ if self.slip() => Some(any),
            Splices::None => None,
            Splices::Text => Some(Piece::Splice {
                operand: self.index(scope.operands),
                clause: Clause::From,
            }),
            Splices::Of(operand) => Some(Piece::Splice {
                operand,
                clause: self.of(&clauses),
            }),
        }
    }

    /// `is_past` says whether these are for a later page.
    fn pieces(&mut self, parameters: &[Parameter], is_past: bool, scope: Scope) -> Box<[Piece]> {
        self.list(3, |d| {
            let piece = match d.below(4) {
                1 if !parameters.is_empty() => {
                    let n = d.index(parameters.len() as u32);
                    let value = parameters.get(n as usize).map(|p| p.value);
                    let is_position = matches!(value, Some(Value::Position(_)));
                    let fits = d.is(is_past || !is_position);
                    fits.then_some(Piece::Parameter(n))
                }
                2 => Some(Piece::Alias(d.u32())),
                3 => d.splice(is_past, scope),
                _ => None,
            };
            piece.unwrap_or_else(|| Piece::Sql(d.words()))
        })
    }

    fn fragments(&mut self, parameters: &[Parameter], scope: Scope) -> Box<[Fragment]> {
        self.list(3, |d| {
            let when = match d.below(4) {
                1 => When::If {
                    operand: if d.slip() { INT } else { BOOL },
                    is: d.flag(),
                },
                2 if d.is(scope.has_past) => When::Past,
                3 => When::Enforced,
                _ => When::Always,
            };
            Fragment {
                when,
                pieces: d.pieces(parameters, when == When::Past, scope),
            }
        })
    }

    fn parameters(&mut self, scope: Scope) -> Box<[Parameter]> {
        self.list(4, |d| {
            let value = match d.below(8) {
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
                6 => Value::Limit(d.count_of_rows(scope.operands)),
                7 => Value::Offset(d.count_of_rows(scope.operands)),
                _ => Value::Operand(d.index(scope.operands)),
            };
            let of_each_row = matches!(value, Value::Field { .. } | Value::Keys { .. });
            let mut stored = d.stored();
            stored.array |= d.is(of_each_row);
            Parameter {
                value,
                stored,
                field: d.maybe(Self::name),
            }
        })
    }

    fn step(&mut self, scope: Scope) -> Step {
        let parameters = self.parameters(scope);
        let fragments = self.fragments(&parameters, scope);
        if scope.takes_over {
            let mut fragments = fragments.into_vec();
            let clause = Clause::Select;
            let operand = match scope.splices {
                Splices::Of(operand) if !self.slip() => operand,
                _ => self.index(scope.operands),
            };
            fragments.push(Fragment::always([Piece::Splice { operand, clause }]));
            return Step {
                fragments: fragments.into(),
                parameters,
                rows: [].into(),
                refusals: [].into(),
            };
        }
        if scope.columns == 0 {
            // A literal that reads nothing.
            return Step {
                fragments,
                parameters,
                rows: [].into(),
                refusals: [].into(),
            };
        }
        // Something is read by every other step, so that any answer fits.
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
        let refusals = self.list(2, |d| Refusal {
            column: d.index(scope.columns),
            error: match d.below(3) {
                0 => RowError::Forbidden,
                1 => RowError::NotFound(d.table()),
                _ => RowError::Conflict(d.name()),
            },
        });
        Step {
            fragments,
            parameters,
            rows: rows.into(),
            refusals: match self.is(!scope.is_sql) {
                true => refusals,
                false => [].into(),
            },
        }
    }

    fn accesses(&mut self) -> Box<[Access]> {
        self.list(2, |d| Access {
            table: d.table(),
            write: d.flag(),
        })
    }

    fn statement_plan(&mut self) -> StatementPlan {
        let signature = self.signature(3);
        let operands = signature.params.len() as u32;
        // The first is only a value.
        let literal = self.maybe(|d| match d.slip() {
            true => d.index(LITERALS.len() as u32),
            false => 1 + d.below(LITERALS.len() as u32 - 1),
        });
        let terminal = literal.and_then(|n| LITERALS.get(n as usize));
        let columns = terminal.map_or(9, |(_, columns)| *columns);
        let takes_over = literal.is_none() && self.flag();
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
        let any = match self.below(8) {
            0 => Answer::Rows,
            1 => Answer::First,
            2 => Answer::One(self.maybe(Self::table)),
            3 => Answer::Value,
            4 => Answer::Affected,
            5 => Answer::Done,
            6 => Answer::Page {
                after: if self.slip() {
                    self.index(operands)
                } else {
                    STR
                },
                size: self.count_of_rows(operands),
                order: order(self, true),
            },
            _ => Answer::Batches {
                size: self.count_of_rows(operands),
                order: order(self, false),
            },
        };
        let answer = match terminal {
            _ if self.slip() => any,
            Some((SqlTerminal::All, _)) => Answer::Rows,
            Some((SqlTerminal::First, _)) => Answer::First,
            Some((SqlTerminal::One, _)) => Answer::One(None),
            Some((SqlTerminal::Scalar, _)) => Answer::Value,
            Some((SqlTerminal::Run, _)) => Answer::Affected,
            Some((SqlTerminal::Fragment, _)) | None => any,
        };
        let (keys, has_past, is_page) = match &answer {
            Answer::Page { order, .. } => (order.keys.len() as u32, true, true),
            Answer::Batches { order, .. } => (order.keys.len() as u32, true, false),
            _ => (0, false, false),
        };
        let is_one = takes_over || self.is(literal.is_some());
        let steps = if is_one { 1 } else { 1 + self.below(3) };
        let splices = match literal {
            Some(_) => Splices::Text,
            None => Splices::Of(self.index(operands)),
        };
        let scope = |own| Scope {
            operands,
            keys,
            has_past,
            is_page,
            takes_over,
            splices,
            is_sql: literal.is_some(),
            columns,
            own,
            steps,
        };
        let has_database = literal.is_some_and(|n| n >= WITH_A_DATABASE);
        StatementPlan {
            literal: literal.map(SqlId),
            steps: (0..steps).map(|own| self.step(scope(own))).collect(),
            answer,
            on: self.is(has_database).then(|| self.index(operands)),
            tables: self.accesses(),
            indexes: self.list(2, Self::name),
            signature,
            place: self.place(),
        }
    }

    fn part_plan(&mut self) -> PartPlan {
        let signature = self.signature(3);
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
            has_past: false,
            is_page: false,
            takes_over: false,
            splices: Splices::None,
            is_sql: false,
            columns: 9,
            own,
            steps,
        };
        let parameters = self.parameters(scope(0));
        let sent = &*parameters;
        let keys = (0..keys).map(|_| Key {
            name: self.name(),
            value: self.pieces(sent, false, scope(0)),
            stored: self.stored(),
            order: self.pieces(sent, false, scope(0)),
            past: self.pieces(sent, true, scope(0)),
            same: self.pieces(sent, true, scope(0)),
        });
        let keys = keys.collect();
        let text = Scope {
            splices: if is_sql { Splices::Text } else { Splices::None },
            ..scope(0)
        };
        let mut from = self.fragments(sent, text);
        if is_first && !is_sql && from.is_empty() && !self.slip() {
            from = [Fragment::always(self.pieces(sent, false, scope(0)))].into();
        }
        let has_more = !is_sql || self.slip();
        let mut tables = self.accesses();
        if is_first && !is_sql && tables.is_empty() && !self.slip() {
            tables = [Access {
                table: self.table(),
                write: false,
            }]
            .into();
        }
        PartPlan {
            keys,
            base,
            select: (0..steps).map(|own| self.step(scope(own))).collect(),
            from,
            filter: match has_more {
                true => self.fragments(sent, scope(0)),
                false => [].into(),
            },
            needs: match has_more {
                true => self.fragments(sent, scope(0)),
                false => [].into(),
            },
            limit: (self.flag() && has_more).then(|| self.count_of_rows(operands)),
            offset: (self.flag() && has_more).then(|| self.count_of_rows(operands)),
            parameters,
            tables,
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
                0 => Every::Interval(match self.slip() {
                    true => self.int(),
                    false => self.int().max(1_000_000),
                }),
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

    /// Event `n` of its image.
    fn event_plan(&mut self, n: usize) -> EventPlan {
        EventPlan {
            name: self.own_name(n),
            codec: self.codec(),
            place: self.place(),
        }
    }

    fn topic_plan(&mut self, n: usize) -> TopicPlan {
        TopicPlan {
            name: self.own_name(n),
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

    /// Table `n`, which begins with its generated key or has another.
    fn a_table(&mut self, n: usize) -> Table {
        let column = |d: &mut Self, n: usize, column| Column {
            name: d.own_name(n),
            stored: d.own_name(n),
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
        let mut columns = vec![column(self, 0, ColumnType::Uuid)];
        for n in 1..1 + self.below(3) as usize {
            let ty = self.column_type();
            columns.push(column(self, n, ty));
        }
        let count = columns.len() as u32;
        let key = if self.flag() {
            TableKey::Declared(self.index(count))
        } else {
            TableKey::Generated
        };
        let own = match key {
            TableKey::Generated => Some(&mut columns[0]),
            TableKey::Declared(n) => columns.get_mut(n as usize),
        };
        if let Some(own) = own {
            own.nullable = self.slip();
            if key != TableKey::Generated && !self.slip() {
                own.column = self.of(&[ColumnType::Text, ColumnType::Bigint]);
            }
        }
        let mut names = 0..;
        let objects = self.list(4, |d| {
            // One that is about a certain column falls back to one that any
            // columns can have.
            let c = d.below(count) as usize;
            let column = &columns[c];
            let kind = match d.below(7) {
                0 => ObjectKind::PrimaryKey,
                1 => ObjectKind::Unique,
                2 if d.is(column.references.is_some()) => {
                    let delete = match d.is(column.nullable) {
                        true => d.of(&[OnDelete::Cascade, OnDelete::SetNull, OnDelete::Restrict]),
                        false => d.of(&[OnDelete::Cascade, OnDelete::Restrict]),
                    };
                    let table = column.references.filter(|_| !d.slip());
                    ObjectKind::Foreign {
                        table: table.unwrap_or_else(|| d.table()),
                        delete,
                    }
                }
                4 if d.is(!column.cases.is_empty()) => ObjectKind::Cases,
                5 => ObjectKind::Refined(d.list(2, Self::limit)),
                6 => ObjectKind::Require {
                    number: if d.slip() { 0 } else { 1 + d.below(200) },
                    message: d.words(),
                    condition: d.maybe(Self::words),
                },
                _ => ObjectKind::Index {
                    automatic: d.flag(),
                },
            };
            let is_of_one = matches!(kind, ObjectKind::Foreign { .. } | ObjectKind::Cases);
            Object {
                name: d.own_name(names.next().unwrap()),
                columns: match d.is(is_of_one) {
                    true => [c as u32].into(),
                    false => d.list(3, |d| d.index(count)),
                },
                kind,
            }
        });
        Table {
            name: ["A", "B"][n].into(),
            stored: self.own_name(n),
            key,
            columns: columns.into(),
            objects,
            policies: Policies {
                read: self.is(n == WITH_A_POLICY.index()),
                write: self.flag(),
                create: self.flag(),
            },
            place: self.place(),
        }
    }

    /// Literal `n`, which can have the ones before it inside.
    fn a_literal(&mut self, n: u32) -> SqlLiteral {
        let (terminal, least) = LITERALS[n as usize];
        let sql_type = |d: &mut Self| SqlType {
            column: d.column_type(),
            array: d.flag(),
            nullable: d.flag(),
        };
        let parameters = self.list(3, sql_type);
        let is_scalar = terminal == SqlTerminal::Scalar;
        let has_more = self.is(least == 2) && self.flag();
        let columns = (0..least as usize + usize::from(has_more)).map(|n| SqlColumn {
            name: if is_scalar {
                "".into()
            } else {
                self.own_name(n)
            },
            ty: sql_type(self),
            required: self.flag() || self.is(is_scalar),
        });
        let columns = columns.collect();
        SqlLiteral {
            pieces: self.list(4, |d| match d.below(3) {
                1 if !parameters.is_empty() => {
                    SqlPiece::Parameter(d.index(parameters.len() as u32))
                }
                2 if d.slip() => SqlPiece::Splice(Some(SqlId(n))),
                2 if n > 0 => SqlPiece::Splice(d.maybe(|d| SqlId(d.index(n)))),
                _ => SqlPiece::Text(d.words()),
            }),
            terminal,
            columns,
            sudo: self.flag(),
            database: self.is(n >= WITH_A_DATABASE).then(|| self.name()),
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
            8 => self.client_plan(n).into(),
            9 => self.job_plan(n).into(),
            10 => self.handler_plan(n).into(),
            11 => self.schedule_plan().into(),
            12 => self.event_plan(n).into(),
            13 => self.topic_plan(n).into(),
            _ => self.error_page_plan().into(),
        }
    }

    fn plans(&mut self, count: usize) -> Plans {
        let mut plans = Plans::new();
        // These come first, and name no program.
        for shape in [Shape::Leaf, Shape::Id(WITH_A_POLICY)] {
            plans.add(CodecPlan {
                nodes: [Node::new(TypeId::STR, shape)].into(),
                place: self.place(),
            });
        }
        plans.add(self.statement_plan());
        plans.add(self.result_plan());
        plans.add(self.event_plan(EVENT as usize));
        plans.add(self.job_plan(5));
        assert_eq!(plans.len() as u32, PLANS);
        for n in plans.len()..plans.len() + count {
            plans.add(self.any_plan(n));
        }
        for n in 0..TABLES as usize {
            plans.add_table(self.a_table(n));
        }
        for n in 0..LITERALS.len() as u32 {
            plans.add_literal(self.a_literal(n));
        }
        plans
    }
}

/// Runs `one` for generated plans, on four threads. Each is a few small
/// plans, so this takes seconds, also without optimisation.
fn for_each_plans(wrong: bool, one: impl Fn(&Plans) + Sync) {
    let numbers = (vec(any::<u32>(), 0..1800), 1usize..5);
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
