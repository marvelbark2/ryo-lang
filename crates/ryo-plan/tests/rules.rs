//! Every rule of the check, broken once: the example with one thing changed.

use std::collections::BTreeSet;

use ryo_plan::check::{Entry, Problem};
use ryo_plan::client::{ClientAnswer, SentAs};
use ryo_plan::codec::{Check, CodecPlan, Field, Limit, Node, Presence, Shape};
use ryo_plan::common::{Content, DefaultValue, Setting, Ty, Verb};
use ryo_plan::examples::names::{literals, tables, types};
use ryo_plan::examples::{COUNTS, Nursery, nursery};
use ryo_plan::id::{
    CodecId, ConstId, ContextId, EventId, FuncId, JobId, LetId, PatternId, PlanId, ResultId, SqlId,
    StatementId, TableId, TypeId,
};
use ryo_plan::literal::{SqlLiteral, SqlPiece, SqlTerminal};
use ryo_plan::markup::{AttributeKind, Escape, HoleValue, MarkupPiece};
use ryo_plan::route::{Guard, Input, Invalid, ResultRow, Segment, Source};
use ryo_plan::statement::{
    Answer, Clause, ColumnType, Fragment, Order, Piece, RowError, RowNode, Stored, Value, When,
};
use ryo_plan::table::{Object, ObjectKind, OnDelete, Table, TableKey};
use ryo_plan::work::{Cron, Every};
use ryo_plan::{Counts, Plan, Plans};

/// The example, taken apart so that it can be changed.
struct Parts {
    plans: Vec<Plan>,
    tables: Vec<Table>,
    literals: Vec<SqlLiteral>,
    /// The ids.
    n: Nursery,
}

impl Parts {
    fn new() -> Parts {
        let n = nursery();
        Parts {
            plans: n.plans.iter().map(|(_, p)| p.clone()).collect(),
            tables: n.plans.tables().to_vec(),
            literals: n.plans.literals().to_vec(),
            n,
        }
    }

    fn together(self) -> Plans {
        let mut plans = Plans::new();
        for plan in self.plans {
            plans.add(plan);
        }
        for table in self.tables {
            plans.add_table(table);
        }
        for literal in self.literals {
            plans.add_literal(literal);
        }
        plans
    }

    /// The program of this type.
    fn codec_of(&self, ty: TypeId) -> PlanId {
        let is = |p: &Plan| matches!(p, Plan::Codec(c) if c.root().unwrap().ty == Ty::of(ty));
        PlanId(self.plans.iter().position(is).unwrap() as u32)
    }
}

/// The plan of a kind at an id, to be changed.
macro_rules! plan {
    ($p:ident, $kind:ident, $id:expr) => {
        match &mut $p.plans[PlanId::from($id).index()] {
            Plan::$kind(plan) => plan,
            other => panic!("a {}", other.kind()),
        }
    };
}

const NOWHERE: u32 = 1000;

/// A change, where it is refused, and why.
struct Case {
    change: fn(&mut Parts) -> Entry,
    problem: Problem,
}

const fn rule(what: &'static str, change: fn(&mut Parts) -> Entry) -> Case {
    Case {
        change,
        problem: Problem::Rule(what),
    }
}

/// The index is [`NOWHERE`].
const fn index(what: &'static str, change: fn(&mut Parts) -> Entry) -> Case {
    Case {
        change,
        problem: Problem::Index {
            what,
            found: NOWHERE as u64,
        },
    }
}

fn on(id: impl Into<PlanId>) -> Entry {
    Entry::Plan(id.into())
}

/// Every place where an index stands, and what it should name.
const INDICES: &[Case] = &[
    index("type", |p| {
        plan!(p, Codec, p.n.branch).nodes[0].ty = TypeId(NOWHERE).into();
        on(p.n.branch)
    }),
    index("type", |p| {
        plan!(p, Statement, p.n.fell).signature.params[0].id = TypeId(NOWHERE);
        on(p.n.fell)
    }),
    index("type", |p| {
        plan!(p, Markup, p.n.page).signature.results[0].id = TypeId(NOWHERE);
        on(p.n.page)
    }),
    index("type", |p| {
        plan!(p, Route, p.n.trees).endpoint.inputs[1].ty = TypeId(NOWHERE).into();
        on(p.n.trees)
    }),
    index("type", |p| {
        let rows = &mut plan!(p, Statement, p.n.overview).steps[0].rows;
        for row in rows {
            let (RowNode::Column { ty, .. }
            | RowNode::Record { ty, .. }
            | RowNode::Rows { ty, .. }) = row;
            ty.id = TypeId(NOWHERE);
        }
        on(p.n.overview)
    }),
    index("function", |p| {
        plan!(p, Route, p.n.trees).handler = FuncId(NOWHERE);
        on(p.n.trees)
    }),
    index("function", |p| {
        plan!(p, Route, p.n.bed_page).endpoint.guards[0] = Guard::Require(FuncId(NOWHERE));
        on(p.n.bed_page)
    }),
    index("function", |p| {
        plan!(p, Route, p.n.bed_page).middleware[0] = FuncId(NOWHERE);
        on(p.n.bed_page)
    }),
    index("function", |p| {
        plan!(p, Route, p.n.bed_page).error_page = Some(FuncId(NOWHERE));
        on(p.n.bed_page)
    }),
    index("function", |p| {
        let invalid = &mut plan!(p, Route, p.n.rename).invalid;
        invalid.as_mut().unwrap().page = FuncId(NOWHERE);
        on(p.n.rename)
    }),
    index("function", |p| {
        let computed = Some(DefaultValue::Computed(FuncId(NOWHERE)));
        plan!(p, Route, p.n.prunings).endpoint.inputs[2].default = computed;
        on(p.n.prunings)
    }),
    index("function", |p| {
        plan!(p, Route, p.n.order).endpoint.ids[0].find = FuncId(NOWHERE);
        on(p.n.order)
    }),
    index("function", |p| {
        plan!(p, Socket, p.n.live).body = FuncId(NOWHERE);
        on(p.n.live)
    }),
    index("function", |p| {
        plan!(p, Socket, p.n.live).message_ids[0].find = FuncId(NOWHERE);
        on(p.n.live)
    }),
    index("function", |p| {
        plan!(p, ErrorPage, p.n.error_page).page = FuncId(NOWHERE);
        on(p.n.error_page)
    }),
    index("function", |p| {
        let steps = &mut plan!(p, Statement, p.n.fell).steps;
        steps[0].parameters[2].value = Value::Computed(FuncId(NOWHERE));
        on(p.n.fell)
    }),
    index("function", |p| {
        for piece in &mut plan!(p, Markup, p.n.page).pieces {
            if let MarkupPiece::Deferred { component, .. } = piece {
                *component = FuncId(NOWHERE);
            }
        }
        on(p.n.page)
    }),
    index("function", |p| {
        let wish = p.codec_of(types::WISH);
        let test = FuncId(NOWHERE);
        plan!(p, Codec, wish).nodes.last_mut().unwrap().checks = [Check::Require {
            test,
            message: "".into(),
        }]
        .into();
        on(wish)
    }),
    index("function", |p| {
        plan!(p, Job, p.n.tally).function = FuncId(NOWHERE);
        on(p.n.tally)
    }),
    index("function", |p| {
        plan!(p, Handler, p.n.tallied).function = FuncId(NOWHERE);
        on(p.n.tallied)
    }),
    index("constant", |p| {
        let nodes = &mut plan!(p, Codec, p.n.branch).nodes;
        let Shape::Record(fields) = &mut nodes.last_mut().unwrap().shape else {
            panic!("no record");
        };
        fields[1].presence = Presence::Default(DefaultValue::Constant(ConstId(NOWHERE)));
        on(p.n.branch)
    }),
    index("constant", |p| {
        let constant = DefaultValue::Constant(ConstId(NOWHERE));
        plan!(p, Env, p.n.carrier_url).default = Some(constant);
        on(p.n.carrier_url)
    }),
    index("let", |p| {
        let limit = &mut plan!(p, Route, p.n.trees).endpoint.rate_limit;
        limit.as_mut().unwrap().value = LetId(NOWHERE);
        on(p.n.trees)
    }),
    index("let", |p| {
        plan!(p, Route, p.n.trees).endpoint.timeout = Setting::Startup(LetId(NOWHERE));
        on(p.n.trees)
    }),
    index("let", |p| {
        plan!(p, Route, p.n.trees).endpoint.max_body = Setting::Startup(LetId(NOWHERE));
        on(p.n.trees)
    }),
    index("let", |p| {
        plan!(p, Route, p.n.trees).endpoint.host = Some(Setting::Startup(LetId(NOWHERE)));
        on(p.n.trees)
    }),
    index("let", |p| {
        plan!(p, Route, p.n.trees).isolation = Setting::Startup(LetId(NOWHERE));
        on(p.n.trees)
    }),
    index("let", |p| {
        plan!(p, Route, p.n.prunings).cache = Some(LetId(NOWHERE));
        on(p.n.prunings)
    }),
    index("let", |p| {
        plan!(p, Socket, p.n.live).endpoint.cors = Some(LetId(NOWHERE));
        on(p.n.live)
    }),
    index("let", |p| {
        plan!(p, Client, p.n.quote).base = Setting::Startup(LetId(NOWHERE));
        on(p.n.quote)
    }),
    index("let", |p| {
        plan!(p, Client, p.n.quote).auth = Some(LetId(NOWHERE));
        on(p.n.quote)
    }),
    index("let", |p| {
        plan!(p, Client, p.n.quote).headers[0] = LetId(NOWHERE);
        on(p.n.quote)
    }),
    index("let", |p| {
        plan!(p, Client, p.n.quote).timeout = Setting::Startup(LetId(NOWHERE));
        on(p.n.quote)
    }),
    index("let", |p| {
        plan!(p, Client, p.n.quote).retries = Setting::Startup(LetId(NOWHERE));
        on(p.n.quote)
    }),
    index("let", |p| {
        plan!(p, Job, p.n.confirm).options.retries = Setting::Startup(LetId(NOWHERE));
        on(p.n.confirm)
    }),
    index("let", |p| {
        plan!(p, Job, p.n.confirm).options.backoff = Setting::Startup(LetId(NOWHERE));
        on(p.n.confirm)
    }),
    index("let", |p| {
        plan!(p, Job, p.n.confirm).options.timeout = Setting::Startup(LetId(NOWHERE));
        on(p.n.confirm)
    }),
    index("let", |p| {
        plan!(p, Job, p.n.confirm).options.unique = Some(Setting::Startup(LetId(NOWHERE)));
        on(p.n.confirm)
    }),
    index("let", |p| {
        let options = &mut plan!(p, Job, p.n.confirm).options;
        options.concurrency = Some(Setting::Startup(LetId(NOWHERE)));
        on(p.n.confirm)
    }),
    index("let", |p| {
        plan!(p, Handler, p.n.tallied).options.queue = Setting::Startup(LetId(NOWHERE));
        on(p.n.tallied)
    }),
    index("let", |p| {
        plan!(p, Handler, p.n.tallied).options.isolation = Setting::Startup(LetId(NOWHERE));
        on(p.n.tallied)
    }),
    index("let", |p| {
        plan!(p, Schedule, p.n.schedules[2]).every = Every::Startup(LetId(NOWHERE));
        on(p.n.schedules[2])
    }),
    index("let", |p| {
        plan!(p, Topic, p.n.news).value = LetId(NOWHERE);
        on(p.n.news)
    }),
    index("context", |p| {
        plan!(p, Route, p.n.bed_page).endpoint.guards[1] = Guard::Context(ContextId(NOWHERE));
        on(p.n.bed_page)
    }),
    index("pattern", |p| {
        let wish = p.codec_of(types::WISH);
        let pattern = Check::Pattern(PatternId(NOWHERE));
        plan!(p, Codec, wish).nodes[4].checks = [pattern].into();
        on(wish)
    }),
    index("table", |p| {
        let measured = p.codec_of(types::MEASURED);
        plan!(p, Codec, measured).nodes[0].shape = Shape::Id(TableId(NOWHERE));
        on(measured)
    }),
    index("table", |p| {
        plan!(p, Route, p.n.order).endpoint.ids[0].table = TableId(NOWHERE);
        on(p.n.order)
    }),
    index("table", |p| {
        let Source::PathRow(lookup) = &mut plan!(p, Route, p.n.trees).endpoint.inputs[0].source
        else {
            panic!("no row");
        };
        lookup.rows.table = TableId(NOWHERE);
        on(p.n.trees)
    }),
    index("table", |p| {
        let refusals = &mut plan!(p, Statement, p.n.fell).steps[0].refusals;
        refusals[0].error = RowError::NotFound(TableId(NOWHERE));
        on(p.n.fell)
    }),
    index("table", |p| {
        let answer = Answer::One(Some(TableId(NOWHERE)));
        plan!(p, Statement, p.n.insert_purchase).answer = answer;
        on(p.n.insert_purchase)
    }),
    index("table", |p| {
        plan!(p, Statement, p.n.fell).tables[0].table = TableId(NOWHERE);
        on(p.n.fell)
    }),
    index("table", |p| {
        plan!(p, Part, p.n.prunings_since).tables[0].table = TableId(NOWHERE);
        on(p.n.prunings_since)
    }),
    index("table", |p| {
        p.tables[tables::TREE.index()].columns[1].references = Some(TableId(NOWHERE));
        Entry::Table(tables::TREE)
    }),
    index("table", |p| {
        for object in &mut p.tables[tables::TREE.index()].objects {
            if let ObjectKind::Foreign { table, .. } = &mut object.kind {
                *table = TableId(NOWHERE);
            }
        }
        Entry::Table(tables::TREE)
    }),
    index("literal", |p| {
        plan!(p, Statement, p.n.growth).literal = Some(SqlId(NOWHERE));
        on(p.n.growth)
    }),
    index("literal", |p| {
        let splice = SqlPiece::Splice(Some(SqlId(NOWHERE)));
        p.literals[literals::RECENT_TREES.index()].pieces[1] = splice;
        Entry::Literal(literals::RECENT_TREES)
    }),
    index("plan", |p| {
        plan!(p, Result, p.n.trees_result).row = ryo_plan::route::ResultRow::Data(CodecId(NOWHERE));
        on(p.n.trees_result)
    }),
    index("plan", |p| {
        plan!(p, Route, p.n.trees).results[0] = ResultId(NOWHERE);
        on(p.n.trees)
    }),
    index("plan", |p| {
        plan!(p, Route, p.n.trees).endpoint.statements[0].plan = PlanId(NOWHERE);
        on(p.n.trees)
    }),
    index("plan", |p| {
        plan!(p, Route, p.n.trees).endpoint.ids[0].statement = StatementId(NOWHERE);
        on(p.n.trees)
    }),
    index("plan", |p| {
        plan!(p, Topic, p.n.news).key = Some(CodecId(NOWHERE));
        on(p.n.news)
    }),
    index("plan", |p| {
        let steps = &mut plan!(p, Statement, p.n.fell).steps;
        steps[0].parameters[0].stored.json = Some(CodecId(NOWHERE));
        on(p.n.fell)
    }),
    index("operand", |p| {
        let steps = &mut plan!(p, Statement, p.n.fell).steps;
        steps[0].parameters[0].value = Value::Operand(NOWHERE);
        on(p.n.fell)
    }),
    index("operand", |p| {
        let steps = &mut plan!(p, Statement, p.n.fell).steps;
        steps[0].parameters[0].value = Value::Limit(NOWHERE);
        on(p.n.fell)
    }),
    index("operand", |p| {
        let steps = &mut plan!(p, Statement, p.n.fell).steps;
        steps[0].parameters[0].value = Value::Offset(NOWHERE);
        on(p.n.fell)
    }),
    index("operand", |p| {
        let steps = &mut plan!(p, Statement, p.n.insert_lines).steps;
        steps[0].parameters[0].value = Value::Field {
            operand: NOWHERE,
            field: 0,
        };
        on(p.n.insert_lines)
    }),
    index("operand", |p| {
        let steps = &mut plan!(p, Statement, p.n.tree_page).steps;
        steps[0].fragments[1].when = When::If {
            operand: NOWHERE,
            is: true,
        };
        on(p.n.tree_page)
    }),
    index("operand", |p| {
        let steps = &mut plan!(p, Statement, p.n.forget).steps;
        for piece in &mut steps[0].fragments[0].pieces {
            if let Piece::Splice { operand, .. } = piece {
                *operand = NOWHERE;
            }
        }
        on(p.n.forget)
    }),
    index("operand", |p| {
        let Answer::Page { after, .. } = &mut plan!(p, Statement, p.n.tree_page).answer else {
            panic!("no page");
        };
        *after = NOWHERE;
        on(p.n.tree_page)
    }),
    index("operand", |p| {
        let Answer::Page { size, .. } = &mut plan!(p, Statement, p.n.tree_page).answer else {
            panic!("no page");
        };
        *size = NOWHERE;
        on(p.n.tree_page)
    }),
    index("operand", |p| {
        let Answer::Batches { size, .. } = &mut plan!(p, Statement, p.n.labels).answer else {
            panic!("no batches");
        };
        *size = NOWHERE;
        on(p.n.labels)
    }),
    index("operand", |p| {
        plan!(p, Statement, p.n.forget_all).on = Some(NOWHERE);
        on(p.n.forget_all)
    }),
    index("operand", |p| {
        plan!(p, Part, p.n.prunings_of_a_bed).base = Some(NOWHERE);
        on(p.n.prunings_of_a_bed)
    }),
    index("operand", |p| {
        plan!(p, Part, p.n.prunings_of_a_bed).limit = Some(NOWHERE);
        on(p.n.prunings_of_a_bed)
    }),
    index("operand", |p| {
        plan!(p, Part, p.n.prunings_of_a_bed).offset = Some(NOWHERE);
        on(p.n.prunings_of_a_bed)
    }),
    index("operand", |p| {
        plan!(p, Markup, p.n.page).pieces[1] = MarkupPiece::Content {
            operand: NOWHERE,
            escape: ryo_plan::markup::Escape::Text,
            scale: None,
        };
        on(p.n.page)
    }),
    index("operand", |p| {
        for piece in &mut plan!(p, Markup, p.n.page).pieces {
            if let MarkupPiece::Attribute { value, .. } = piece {
                *value = HoleValue::Operand(NOWHERE);
            }
        }
        on(p.n.page)
    }),
    index("operand", |p| {
        for piece in &mut plan!(p, Markup, p.n.page).pieces {
            if let MarkupPiece::Deferred { arguments, .. } = piece {
                arguments[0] = NOWHERE;
            }
        }
        on(p.n.page)
    }),
    index("operand", |p| {
        for piece in &mut plan!(p, Markup, p.n.page).pieces {
            if let MarkupPiece::Deferred { fallback, .. } = piece {
                *fallback = Some(NOWHERE);
            }
        }
        on(p.n.page)
    }),
    index("node", |p| {
        plan!(p, Codec, p.n.branch).nodes[2].shape = Shape::List(NOWHERE);
        on(p.n.branch)
    }),
    index("input", |p| {
        plan!(p, Route, p.n.trees).endpoint.path[2] = Segment::Param(NOWHERE);
        on(p.n.trees)
    }),
    index("input", |p| {
        let invalid = &mut plan!(p, Route, p.n.rename).invalid;
        invalid.as_mut().unwrap().inputs[0] = NOWHERE;
        on(p.n.rename)
    }),
    index("parameter", |p| {
        plan!(p, Client, p.n.quote).path[1] = Segment::Param(NOWHERE);
        on(p.n.quote)
    }),
    index("parameter", |p| {
        let steps = &mut plan!(p, Statement, p.n.fell).steps;
        steps[0].fragments[0] = Fragment::always([Piece::Parameter(NOWHERE)]);
        on(p.n.fell)
    }),
    index("parameter", |p| {
        plan!(p, Part, p.n.prunings_since).keys[0].past = [Piece::Parameter(NOWHERE)].into();
        on(p.n.prunings_since)
    }),
    index("parameter", |p| {
        plan!(p, Part, p.n.prunings_since).keys[0].same = [Piece::Parameter(NOWHERE)].into();
        on(p.n.prunings_since)
    }),
    index("parameter", |p| {
        plan!(p, Part, p.n.prunings_since).keys[0].value = [Piece::Parameter(NOWHERE)].into();
        on(p.n.prunings_since)
    }),
    index("parameter", |p| {
        plan!(p, Part, p.n.prunings_since).keys[0].order = [Piece::Parameter(NOWHERE)].into();
        on(p.n.prunings_since)
    }),
    index("parameter", |p| {
        let needs = Fragment::always([Piece::Parameter(NOWHERE)]);
        plan!(p, Part, p.n.prunings_of_a_bed).needs[0] = needs;
        on(p.n.prunings_of_a_bed)
    }),
    index("parameter", |p| {
        p.literals[literals::GROWTH.index()].pieces[1] = SqlPiece::Parameter(NOWHERE);
        Entry::Literal(literals::GROWTH)
    }),
    index("column", |p| {
        let steps = &mut plan!(p, Statement, p.n.growth).steps;
        let RowNode::Column { column, .. } = &mut steps[0].rows[0] else {
            panic!("no column");
        };
        *column = NOWHERE;
        on(p.n.growth)
    }),
    index("column", |p| {
        let rows = &mut plan!(p, Statement, p.n.growth).steps[0].rows;
        let RowNode::Record { present, .. } = rows.last_mut().unwrap() else {
            panic!("no record");
        };
        *present = Some(NOWHERE);
        on(p.n.growth)
    }),
    index("column", |p| {
        p.tables[tables::GROWER.index()].key = TableKey::Declared(NOWHERE);
        Entry::Table(tables::GROWER)
    }),
    index("column", |p| {
        p.tables[tables::GROWER.index()].objects[0].columns[0] = NOWHERE;
        Entry::Table(tables::GROWER)
    }),
    index("step", |p| {
        let steps = &mut plan!(p, Statement, p.n.overview).steps;
        steps[1].parameters[0].value = Value::Keys {
            step: NOWHERE,
            column: 0,
        };
        on(p.n.overview)
    }),
    index("step", |p| {
        for row in &mut plan!(p, Statement, p.n.overview).steps[0].rows {
            if let RowNode::Rows { step, .. } = row {
                *step = NOWHERE;
            }
        }
        on(p.n.overview)
    }),
    index("row node", |p| {
        for row in &mut plan!(p, Statement, p.n.tree_page).steps[0].rows {
            if let RowNode::Record { fields, .. } = row {
                fields[0].1 = NOWHERE;
            }
        }
        on(p.n.tree_page)
    }),
    index("order key", |p| {
        let steps = &mut plan!(p, Statement, p.n.tree_page).steps;
        steps[0].parameters[5].value = Value::Position(NOWHERE);
        on(p.n.tree_page)
    }),
    index("order key", |p| {
        plan!(p, Part, p.n.prunings_since).parameters[2].value = Value::Position(NOWHERE);
        on(p.n.prunings_since)
    }),
];

const TAKEN_OVER: &str = "rows, refusals or steps beside those of the query that is taken over";
const FIRST_PART: &str = "a query without a select list, a table and the key of it";
const ONLY_TEXT: &str = "an `sql` value that has more than its text";
const ELSEWHERE: &str =
    "a record from the body of a `get`, or from the query string of another route";
const IN_ORDER: &str = "a page for a form that does not take all inputs in their order";
const LONG_NAME: &str = "a name in the database of more than 63 bytes";
const UNRESOLVED: &str = "an `id` that nobody resolves, though its table has a read policy";
const AGAIN: &str = "another try of a call that must not be repeated";
const NO_DOCUMENT: &str = "markup of which it is not said right whether it is a document";
const DIGITS: &str = "more than 18 digits after the point";
const NO_FAILURE: &str = "an error whose status is that of no failure";
const POSITION: &str = "a position to go on from where there may be none";
const NO_INT: &str = "a number of rows that is no `int`";
const ONCE: &str = "a select list that is not spliced in once and always";
const A_CLAUSE: &str = "a clause of a query in the text of an `sql`";
const DATABASE: &str = "a statement and its literal that do not both name a database";
const TERMINAL: &str = "an answer that the terminal of the literal does not give";
const INSIDE: &str = "a query that is spliced into a part of another";
const FOREIGN: &str = "a foreign key that is not about the column that names the table";

/// The other rules.
const RULES: &[Case] = &[
    // A name that is empty: every name there is.
    rule("a name that is empty", |p| {
        plan!(p, Job, p.n.tally).name = "".into();
        on(p.n.tally)
    }),
    rule("a name that is empty", |p| {
        plan!(p, Job, p.n.tally).place.file = "".into();
        on(p.n.tally)
    }),
    rule("a name that is empty", |p| {
        plan!(p, Handler, p.n.tallied).options.queue = Setting::Known("".into());
        on(p.n.tallied)
    }),
    rule("a name that is empty", |p| {
        plan!(p, Handler, p.n.tallied).name = "".into();
        on(p.n.tallied)
    }),
    rule("a name that is empty", |p| {
        plan!(p, Event, p.n.measured).name = "".into();
        on(p.n.measured)
    }),
    rule("a name that is empty", |p| {
        plan!(p, Topic, p.n.news).name = "".into();
        on(p.n.news)
    }),
    rule("a name that is empty", |p| {
        plan!(p, Env, p.n.carrier_url).name = "".into();
        on(p.n.carrier_url)
    }),
    rule("a name that is empty", |p| {
        plan!(p, Env, p.n.carrier_url).reader = "".into();
        on(p.n.carrier_url)
    }),
    rule("a name that is empty", |p| {
        plan!(p, Client, p.n.quote).client = "".into();
        on(p.n.quote)
    }),
    rule("a name that is empty", |p| {
        plan!(p, Client, p.n.quote).function = "".into();
        on(p.n.quote)
    }),
    rule("a name that is empty", |p| {
        plan!(p, Client, p.n.quote).sent[0].name = "".into();
        on(p.n.quote)
    }),
    rule("a name that is empty", |p| {
        plan!(p, Route, p.n.trees).endpoint.path[0] = Segment::Literal("".into());
        on(p.n.trees)
    }),
    rule("a name that is empty", |p| {
        plan!(p, Route, p.n.trees).endpoint.host = Some(Setting::Known("".into()));
        on(p.n.trees)
    }),
    rule("a name that is empty", |p| {
        plan!(p, Route, p.n.trees).endpoint.inputs[0].name = "".into();
        on(p.n.trees)
    }),
    rule("a name that is empty", |p| {
        let limit = &mut plan!(p, Route, p.n.trees).endpoint.rate_limit;
        limit.as_mut().unwrap().scope = "".into();
        on(p.n.trees)
    }),
    rule("a name that is empty", |p| {
        plan!(p, ErrorPage, p.n.error_page).path[0] = "".into();
        on(p.n.error_page)
    }),
    rule("a name that is empty", |p| {
        for piece in &mut plan!(p, Markup, p.n.page).pieces {
            if let MarkupPiece::Attribute { name, .. } = piece {
                *name = "".into();
            }
        }
        on(p.n.page)
    }),
    rule("a name that is empty", |p| {
        for piece in &mut plan!(p, Markup, p.n.page).pieces {
            if let MarkupPiece::Attribute { value, .. } = piece {
                *value = HoleValue::Asset("".into());
            }
        }
        on(p.n.page)
    }),
    rule("a name that is empty", |p| {
        for piece in &mut plan!(p, Markup, p.n.page).pieces {
            if let MarkupPiece::Deferred { name, .. } = piece {
                *name = "".into();
            }
        }
        on(p.n.page)
    }),
    rule("a name that is empty", |p| {
        let nodes = &mut plan!(p, Codec, p.n.branch).nodes;
        let Shape::Record(fields) = &mut nodes.last_mut().unwrap().shape else {
            panic!("no record");
        };
        fields[0].name = "".into();
        on(p.n.branch)
    }),
    rule("a name that is empty", |p| {
        let say = p.codec_of(types::SAY);
        let Shape::Enum(cases) = &mut plan!(p, Codec, say).nodes.last_mut().unwrap().shape else {
            panic!("no enum");
        };
        cases[1].name = "".into();
        on(say)
    }),
    rule("a name that is empty", |p| {
        let nodes = &mut plan!(p, Codec, p.n.sold_out).nodes;
        let Shape::Error { name, .. } = &mut nodes.last_mut().unwrap().shape else {
            panic!("no error");
        };
        *name = "".into();
        on(p.n.sold_out)
    }),
    rule("a name that is empty", |p| {
        let steps = &mut plan!(p, Statement, p.n.fell).steps;
        steps[0].parameters[1].field = Some("".into());
        on(p.n.fell)
    }),
    rule("a name that is empty", |p| {
        let steps = &mut plan!(p, Statement, p.n.fell).steps;
        steps[0].refusals[0].error = RowError::Conflict("".into());
        on(p.n.fell)
    }),
    rule("a name that is empty", |p| {
        plan!(p, Statement, p.n.fell).indexes[0] = "".into();
        on(p.n.fell)
    }),
    rule("a name that is empty", |p| {
        plan!(p, Part, p.n.prunings_since).keys[1].name = "".into();
        on(p.n.prunings_since)
    }),
    rule("a name that is empty", |p| {
        plan!(p, Part, p.n.prunings_of_a_bed).indexes[0] = "".into();
        on(p.n.prunings_of_a_bed)
    }),
    rule("a name that is empty", |p| {
        p.tables[tables::BED.index()].name = "".into();
        Entry::Table(tables::BED)
    }),
    rule("a name that is empty", |p| {
        p.tables[tables::BED.index()].stored = "".into();
        Entry::Table(tables::BED)
    }),
    rule("a name that is empty", |p| {
        p.tables[tables::BED.index()].columns[1].name = "".into();
        Entry::Table(tables::BED)
    }),
    rule("a name that is empty", |p| {
        p.tables[tables::BED.index()].columns[1].stored = "".into();
        Entry::Table(tables::BED)
    }),
    rule("a name that is empty", |p| {
        p.tables[tables::TREE.index()].columns[4].cases[0] = "".into();
        Entry::Table(tables::TREE)
    }),
    rule("a name that is empty", |p| {
        p.tables[tables::BED.index()].objects[0].name = "".into();
        Entry::Table(tables::BED)
    }),
    rule("a name that is empty", |p| {
        p.literals[literals::GROWTH.index()].columns[0].name = "".into();
        Entry::Literal(literals::GROWTH)
    }),
    rule("a name that is empty", |p| {
        p.literals[literals::FORGET_ALL.index()].database = Some("".into());
        Entry::Literal(literals::FORGET_ALL)
    }),
    // Signatures, and the kinds of plans.
    rule("a signature with more than two results", |p| {
        let text = Ty::of(TypeId::STR);
        plan!(p, Statement, p.n.growth).signature.results = [text; 3].into();
        on(p.n.growth)
    }),
    rule("a plan that is no codec where one is named", |p| {
        plan!(p, Job, p.n.confirm).arguments = CodecId(PlanId::from(p.n.tally).0);
        on(p.n.confirm)
    }),
    rule("a plan that is no statement where one is named", |p| {
        let part = StatementId(PlanId::from(p.n.prunings_since).0);
        plan!(p, Route, p.n.trees).endpoint.ids[0].statement = part;
        on(p.n.trees)
    }),
    rule(
        "a plan that is no statement and no part where one is named",
        |p| {
            plan!(p, Route, p.n.trees).endpoint.statements[0].plan = p.n.trees.into();
            on(p.n.trees)
        },
    ),
    rule("a plan that is no result where one is named", |p| {
        plan!(p, Route, p.n.trees).results[0] = ResultId(0);
        on(p.n.trees)
    }),
    rule("a plan that is no job where one is named", |p| {
        let handler = JobId(PlanId::from(p.n.tallied).0);
        plan!(p, Schedule, p.n.schedules[0]).job = handler;
        on(p.n.schedules[0])
    }),
    rule("a plan that is no event where one is named", |p| {
        plan!(p, Handler, p.n.tallied).event = EventId(PlanId::from(p.n.news).0);
        on(p.n.tallied)
    }),
    // Codec programs.
    rule("a codec program without a node", |p| {
        plan!(p, Codec, p.n.branch).nodes = [].into();
        on(p.n.branch)
    }),
    rule("a node that names itself or a later one", |p| {
        plan!(p, Codec, p.n.branch).nodes[2].shape = Shape::List(2);
        on(p.n.branch)
    }),
    rule("a node that names itself or a later one", |p| {
        let nodes = &mut plan!(p, Codec, p.n.branch).nodes;
        nodes[1].shape = Shape::Map { key: 0, value: 2 };
        on(p.n.branch)
    }),
    rule("a node that names itself or a later one", |p| {
        let nodes = &mut plan!(p, Codec, p.n.branch).nodes;
        let Shape::Record(fields) = &mut nodes.last_mut().unwrap().shape else {
            panic!("no record");
        };
        fields[0].node = 3;
        on(p.n.branch)
    }),
    rule("a plan that is no codec where one is named", |p| {
        let job = CodecId(p.n.confirm.0);
        plan!(p, Codec, p.n.branch).nodes[0].shape = Shape::Program(job);
        on(p.n.branch)
    }),
    rule("a codec program that is only itself", |p| {
        let node = Node::new(types::BRANCH, Shape::Program(p.n.branch));
        plan!(p, Codec, p.n.branch).nodes = [node].into();
        on(p.n.branch)
    }),
    rule("a codec program that is only itself", |p| {
        // Two that are each other.
        let place = plan!(p, Codec, p.n.branch).place.clone();
        let next = p.plans.len() as u32;
        for other in [next + 1, next] {
            let node = Node::new(types::BRANCH, Shape::Program(CodecId(other)));
            let plan = CodecPlan {
                nodes: [node].into(),
                place: place.clone(),
            };
            p.plans.push(plan.into());
        }
        on(PlanId(next))
    }),
    // Names of jobs and handlers.
    rule("two jobs of one name", |p| {
        let name = plan!(p, Job, p.n.tally).name.clone();
        plan!(p, Job, p.n.water).name = name;
        on(p.n.water)
    }),
    rule("two handlers of one name", |p| {
        let name = plan!(p, Handler, p.n.on_measured).name.clone();
        plan!(p, Handler, p.n.tallied).name = name;
        on(p.n.tallied)
    }),
    rule("two events of one name", |p| {
        let again = p.plans[PlanId::from(p.n.measured).index()].clone();
        p.plans.push(again);
        on(PlanId(p.plans.len() as u32 - 1))
    }),
    rule("two topics of one name", |p| {
        plan!(p, Topic, p.n.weather).name = "news".into();
        on(p.n.weather)
    }),
    rule("a client with two functions of one name", |p| {
        plan!(p, Client, p.n.track).function = "quote".into();
        on(p.n.track)
    }),
    // Other names that something else has already.
    rule("two fields of one name", |p| {
        fields(p, p.n.branch)[1].name = "height".into();
        on(p.n.branch)
    }),
    rule("two fields of one name", |p| {
        let say = p.codec_of(types::SAY);
        fields(p, CodecId(say.0))[1].name = "tree".into();
        on(say)
    }),
    rule("two fields of one name", |p| {
        let sold_out = plan!(p, Codec, p.n.sold_out);
        let Shape::Error { fields, .. } = &mut sold_out.nodes.last_mut().unwrap().shape else {
            panic!("no error");
        };
        *fields = [fields[0].clone(), fields[0].clone()].into();
        on(p.n.sold_out)
    }),
    rule("two cases of one name", |p| {
        let say = p.codec_of(types::SAY);
        let Shape::Enum(cases) = &mut plan!(p, Codec, say).nodes.last_mut().unwrap().shape else {
            panic!("no enum");
        };
        cases[1].name = "measured".into();
        on(say)
    }),
    rule("a field of a case that is called `type`", |p| {
        let say = p.codec_of(types::SAY);
        fields(p, CodecId(say.0))[0].name = "type".into();
        on(say)
    }),
    rule(
        "a field of an error with a name that every error has",
        |p| {
            fields(p, p.n.sold_out)[0].name = "status".into();
            on(p.n.sold_out)
        },
    ),
    rule(NO_FAILURE, |p| status(p, 200)),
    rule(NO_FAILURE, |p| status(p, 399)),
    rule(NO_FAILURE, |p| status(p, 600)),
    rule("two inputs of one name", |p| {
        plan!(p, Route, p.n.trees).endpoint.inputs[1].name = "bed".into();
        on(p.n.trees)
    }),
    rule("two inputs of one name", |p| {
        plan!(p, Socket, p.n.live).endpoint.inputs[1].name = "bed".into();
        on(p.n.live)
    }),
    rule("two values of one name", |p| {
        plan!(p, Client, p.n.quote).sent[1].name = "postcode".into();
        on(p.n.quote)
    }),
    rule("two columns of one name", |p| {
        p.tables[tables::BED.index()].columns[2].name = "name".into();
        Entry::Table(tables::BED)
    }),
    rule("two columns of one name", |p| {
        p.literals[literals::GROWTH.index()].columns[2].name = "stage".into();
        Entry::Literal(literals::GROWTH)
    }),
    rule("two columns of one name in the database", |p| {
        p.tables[tables::BED.index()].columns[2].stored = "name".into();
        Entry::Table(tables::BED)
    }),
    rule("two constraints or indexes of one name", |p| {
        p.tables[tables::BED.index()].objects[4].name = "bed_pkey".into();
        Entry::Table(tables::BED)
    }),
    rule("two tables of one name in the database", |p| {
        p.tables[tables::TREE.index()].stored = "growers".into();
        Entry::Table(tables::TREE)
    }),
    // Bytes are what counts: there are fewer letters.
    rule(LONG_NAME, |p| {
        p.tables[tables::BED.index()].stored = "\u{e9}".repeat(32).into();
        Entry::Table(tables::BED)
    }),
    rule(LONG_NAME, |p| {
        p.tables[tables::BED.index()].columns[1].stored = "x".repeat(64).into();
        Entry::Table(tables::BED)
    }),
    rule(LONG_NAME, |p| {
        p.tables[tables::BED.index()].objects[0].name = "x".repeat(64).into();
        Entry::Table(tables::BED)
    }),
    // Paths.
    rule("a segment of a path for a value that is not one", |p| {
        plan!(p, Route, p.n.trees).endpoint.path[2] = Segment::Param(1);
        on(p.n.trees)
    }),
    rule("a segment of a path for a value that is not one", |p| {
        // A row has a key, and no path is one.
        plan!(p, Route, p.n.bed_page).endpoint.path[2] = Segment::Rest(0);
        on(p.n.bed_page)
    }),
    rule("a segment of a path for a value that is not one", |p| {
        // One that is the rest cannot be a segment.
        plan!(p, Route, p.n.echo).endpoint.inputs[0].source = Source::PathRest;
        plan!(p, Route, p.n.echo).endpoint.path[1] = Segment::Param(0);
        on(p.n.echo)
    }),
    rule("a segment of a path for a value that is not one", |p| {
        plan!(p, Client, p.n.quote).path[1] = Segment::Param(1);
        on(p.n.quote)
    }),
    rule("a value from the path that no segment names", |p| {
        plan!(p, Route, p.n.trees).endpoint.path[2] = Segment::Literal("one".into());
        on(p.n.trees)
    }),
    rule("a value from the path that no segment names", |p| {
        plan!(p, Client, p.n.quote).sent[1].to = SentAs::Path;
        on(p.n.quote)
    }),
    rule("a segment after the rest of a path", |p| {
        let endpoint = &mut plan!(p, Route, p.n.trees).endpoint;
        endpoint.inputs[0].source = Source::PathRest;
        // `/api/beds/{bed...}/trees`
        assert_eq!(endpoint.path.len(), 4);
        endpoint.path[2] = Segment::Rest(0);
        on(p.n.trees)
    }),
    rule("a segment after the rest of a path", |p| {
        // Nor in what a client asks for.
        let path = [Segment::Rest(0), Segment::Literal("days".into())];
        plan!(p, Client, p.n.quote).path = path.into();
        on(p.n.quote)
    }),
    rule("an input that two segments of a path name", |p| {
        plan!(p, Route, p.n.trees).endpoint.path[1] = Segment::Param(0);
        on(p.n.trees)
    }),
    rule("an input that two segments of a path name", |p| {
        plan!(p, Route, p.n.echo).endpoint.path[0] = Segment::Param(0);
        on(p.n.echo)
    }),
    // Routes.
    rule("a `require` after a context", |p| {
        plan!(p, Route, p.n.bed_page).endpoint.guards.swap(0, 1);
        on(p.n.bed_page)
    }),
    rule("two inputs that are a record or a body", |p| {
        add_input(p, p.n.order.into(), Source::JsonBody)
    }),
    rule("two inputs that are a record or a body", |p| {
        let bed = p.codec_of(types::NAMING);
        add_input(p, p.n.rename.into(), Source::Body(CodecId(bed.0)))
    }),
    rule(ELSEWHERE, |p| {
        let Source::QueryRecord(codec) = plan!(p, Route, p.n.trees).endpoint.inputs[1].source
        else {
            panic!("no record");
        };
        plan!(p, Route, p.n.trees).endpoint.inputs[1].source = Source::Body(codec);
        on(p.n.trees)
    }),
    rule(ELSEWHERE, |p| {
        let Source::Body(codec) = plan!(p, Route, p.n.order).endpoint.inputs[0].source else {
            panic!("no body");
        };
        plan!(p, Route, p.n.order).endpoint.inputs[0].source = Source::QueryRecord(codec);
        on(p.n.order)
    }),
    rule("a safe route that is no `get`", |p| {
        plan!(p, Route, p.n.order).safe = true;
        plan!(p, Route, p.n.order).idempotent = false;
        on(p.n.order)
    }),
    rule("a safe route that is a transaction or idempotent", |p| {
        plan!(p, Route, p.n.trees).transaction = true;
        on(p.n.trees)
    }),
    rule("a safe route that is a transaction or idempotent", |p| {
        plan!(p, Route, p.n.trees).idempotent = true;
        on(p.n.trees)
    }),
    rule("a body of a safe route", |p| {
        add_input(p, p.n.echo.into(), Source::JsonBody)
    }),
    rule("a body of a safe route", |p| {
        add_input(p, p.n.echo.into(), Source::RawBody)
    }),
    rule(
        "a transaction with a body that can be read only once",
        |p| {
            let route = plan!(p, Route, p.n.rename);
            assert!(route.transaction);
            route.endpoint.inputs[1].source = Source::RawBody;
            route.invalid = None;
            on(p.n.rename)
        },
    ),
    rule("a cache of what is not safe", |p| {
        plan!(p, Route, p.n.order).cache = Some(LetId(0));
        on(p.n.order)
    }),
    rule(IN_ORDER, |p| form(p, [1, 0].into())),
    rule(IN_ORDER, |p| form(p, [0].into())),
    rule(IN_ORDER, |p| form(p, [0, 1, 1].into())),
    rule("a page for a form of a route without a record", |p| {
        plan!(p, Route, p.n.rename).endpoint.inputs[1].source = Source::JsonBody;
        on(p.n.rename)
    }),
    rule("a result that is a stream of text", |p| {
        plan!(p, Result, p.n.labels_result).row = ResultRow::Stream(Content::Text);
        on(p.n.labels_result)
    }),
    // Socket routes.
    rule("a socket route without its one connection", |p| {
        let endpoint = &mut plan!(p, Socket, p.n.live).endpoint;
        endpoint.inputs = endpoint.inputs[..1].into();
        on(p.n.live)
    }),
    rule("a socket route without its one connection", |p| {
        add_input(p, p.n.live.into(), Source::Connection)
    }),
    rule("a body of a socket route", |p| {
        add_input(p, p.n.live.into(), Source::JsonBody)
    }),
    rule("a body of a socket route", |p| {
        add_input(p, p.n.live.into(), Source::RawBody)
    }),
    rule("a body of a socket route", |p| {
        let naming = p.codec_of(types::NAMING);
        add_input(p, p.n.live.into(), Source::Body(CodecId(naming.0)))
    }),
    rule("a message that is neither JSON nor bytes", |p| {
        plan!(p, Socket, p.n.live).incoming = Content::Text;
        on(p.n.live)
    }),
    rule("a message that is neither JSON nor bytes", |p| {
        plan!(p, Socket, p.n.live).outgoing = Content::Html;
        on(p.n.live)
    }),
    // Ids.
    rule("a table whose `id`s are resolved twice", |p| {
        let ids = &mut plan!(p, Route, p.n.trees).endpoint.ids;
        *ids = [ids[0], ids[0]].into();
        on(p.n.trees)
    }),
    rule("a table whose `id`s are resolved twice", |p| {
        let ids = &mut plan!(p, Socket, p.n.live).message_ids;
        *ids = [ids[0], ids[0]].into();
        on(p.n.live)
    }),
    rule(
        "`id`s that are resolved for a table without a read policy",
        |p| {
            p.tables[tables::SPECIES.index()].policies.read = false;
            on(p.n.trees)
        },
    ),
    rule(UNRESOLVED, |p| {
        plan!(p, Route, p.n.trees).endpoint.ids = [].into();
        on(p.n.trees)
    }),
    rule(UNRESOLVED, |p| {
        plan!(p, Route, p.n.order).endpoint.ids = [].into();
        on(p.n.order)
    }),
    rule(UNRESOLVED, |p| {
        plan!(p, Socket, p.n.live).message_ids = [].into();
        on(p.n.live)
    }),
    rule(UNRESOLVED, |p| {
        // One in a path.
        let Source::Path(codec) = plan!(p, Route, p.n.echo).endpoint.inputs[0].source else {
            panic!("no value");
        };
        let tree = Node::new(types::TREE_ID, Shape::Id(tables::TREE));
        plan!(p, Codec, codec).nodes = [tree].into();
        on(p.n.echo)
    }),
    rule(UNRESOLVED, |p| {
        // Another table is.
        let species = plan!(p, Route, p.n.trees).endpoint.ids[0];
        plan!(p, Socket, p.n.live).message_ids = [species].into();
        on(p.n.live)
    }),
    rule(UNRESOLVED, |p| {
        // It is in a program that the program of the message names.
        plan!(p, Socket, p.n.live).incoming = Content::Json(behind(p, types::SAY));
        plan!(p, Socket, p.n.live).message_ids = [].into();
        on(p.n.live)
    }),
    rule("a connection for what is no socket route", |p| {
        plan!(p, Route, p.n.order).endpoint.inputs[0].source = Source::Connection;
        on(p.n.order)
    }),
    rule(
        "a client function that does not send each of its operands",
        |p| {
            let sent = plan!(p, Client, p.n.quote).sent[..1].to_vec();
            plan!(p, Client, p.n.quote).sent = sent.into();
            on(p.n.quote)
        },
    ),
    // Client functions.
    rule("more bodies than the method has", |p| {
        plan!(p, Client, p.n.book).verb = Verb::Delete;
        on(p.n.book)
    }),
    rule("more bodies than the method has", |p| {
        let quote = plan!(p, Client, p.n.quote);
        quote.verb = Verb::Put;
        quote.path = [].into();
        quote.sent[0].to = SentAs::Body;
        quote.sent[1].to = SentAs::Body;
        on(p.n.quote)
    }),
    rule(
        "a record in the query string of a method that has a body",
        |p| {
            plan!(p, Client, p.n.track).verb = Verb::Put;
            on(p.n.track)
        },
    ),
    rule(AGAIN, |p| {
        plan!(p, Client, p.n.book).idempotent = false;
        plan!(p, Client, p.n.book).retries = Setting::Known(1);
        on(p.n.book)
    }),
    rule(AGAIN, |p| {
        plan!(p, Client, p.n.book).verb = Verb::Patch;
        plan!(p, Client, p.n.book).idempotent = false;
        plan!(p, Client, p.n.book).retries = Setting::Startup(LetId(0));
        on(p.n.book)
    }),
    rule("an answer that is markup", |p| {
        plan!(p, Client, p.n.quote).answer = ClientAnswer::Value(Content::Html);
        on(p.n.quote)
    }),
    rule(
        "a stream of an answer that is neither JSON nor bytes",
        |p| {
            plan!(p, Client, p.n.track).answer = ClientAnswer::Stream(Content::Text);
            on(p.n.track)
        },
    ),
    rule(
        "a stream of an answer that is neither JSON nor bytes",
        |p| {
            plan!(p, Client, p.n.track).answer = ClientAnswer::Stream(Content::Html);
            on(p.n.track)
        },
    ),
    // Markup.
    rule("two constants of markup in a row", |p| {
        let text = MarkupPiece::Constant("<hr>".into());
        plan!(p, Markup, p.n.fallback).pieces = [text.clone(), text].into();
        on(p.n.fallback)
    }),
    rule("a constant of markup that is empty", |p| {
        let text = MarkupPiece::Constant("".into());
        plan!(p, Markup, p.n.fallback).pieces = [text].into();
        on(p.n.fallback)
    }),
    rule(NO_DOCUMENT, |p| {
        plan!(p, Markup, p.n.page).document = false;
        on(p.n.page)
    }),
    rule(NO_DOCUMENT, |p| {
        plan!(p, Markup, p.n.fallback).document = true;
        on(p.n.fallback)
    }),
    rule(NO_DOCUMENT, |p| {
        // The name of another element.
        plan!(p, Markup, p.n.page).pieces[0] = MarkupPiece::Constant("<html-map>".into());
        on(p.n.page)
    }),
    rule(NO_DOCUMENT, |p| {
        // A component comes first, whatever it writes.
        let page = plan!(p, Markup, p.n.page);
        let part = |p: &&MarkupPiece| matches!(p, MarkupPiece::Deferred { .. });
        let part = page.pieces.iter().find(part).unwrap().clone();
        page.pieces = [part].iter().chain(&page.pieces).cloned().collect();
        on(p.n.page)
    }),
    rule(
        "a method in the address of a form that a browser can send with it",
        |p| action(p, Verb::Get),
    ),
    rule(
        "a method in the address of a form that a browser can send with it",
        |p| action(p, Verb::Post),
    ),
    rule("a file of the assets where no address stands", |p| {
        for piece in &mut plan!(p, Markup, p.n.page).pieces {
            if let MarkupPiece::Attribute {
                kind: AttributeKind::Class,
                value,
                ..
            } = piece
            {
                *value = HoleValue::Asset("office.css".into());
            }
        }
        on(p.n.page)
    }),
    // Digits after the point: every place where their number stands.
    rule(DIGITS, |p| {
        let page = p.codec_of(types::TREE_PAGE);
        plan!(p, Codec, page).nodes[3].checks = [Check::Limit(Limit::Scale(19))].into();
        on(page)
    }),
    rule(DIGITS, |p| {
        let tag = plan!(p, Markup, p.n.price_tag);
        let MarkupPiece::Attribute { scale, .. } = &mut tag.pieces[1] else {
            panic!("no attribute");
        };
        *scale = Some(19);
        on(p.n.price_tag)
    }),
    rule(DIGITS, |p| {
        let tag = plan!(p, Markup, p.n.price_tag);
        let MarkupPiece::Content { scale, .. } = &mut tag.pieces[3] else {
            panic!("no content");
        };
        *scale = Some(19);
        on(p.n.price_tag)
    }),
    rule(DIGITS, |p| {
        let steps = &mut plan!(p, Statement, p.n.fell).steps;
        steps[0].parameters[1].stored = Stored::of(numeric(19));
        on(p.n.fell)
    }),
    rule(DIGITS, |p| {
        p.tables[tables::SPECIES.index()].columns[1].column = numeric(19);
        Entry::Table(tables::SPECIES)
    }),
    rule(DIGITS, |p| {
        for object in &mut p.tables[tables::TREE.index()].objects {
            if let ObjectKind::Refined(limits) = &mut object.kind {
                *limits = [Limit::Scale(19)].into();
            }
        }
        Entry::Table(tables::TREE)
    }),
    rule(DIGITS, |p| {
        p.literals[literals::GROWTH.index()].columns[1].ty.column = numeric(19);
        Entry::Literal(literals::GROWTH)
    }),
    rule(DIGITS, |p| {
        p.literals[literals::GROWTH.index()].parameters[0].column = numeric(19);
        Entry::Literal(literals::GROWTH)
    }),
    // Schedules and `env`.
    rule("a schedule of less than a second", |p| {
        plan!(p, Schedule, p.n.schedules[0]).every = Every::Interval(999_999);
        on(p.n.schedules[0])
    }),
    rule("a schedule of less than a second", |p| {
        plan!(p, Schedule, p.n.schedules[0]).every = Every::Interval(-3_600_000_000);
        on(p.n.schedules[0])
    }),
    rule("a time of a schedule that does not exist", |p| {
        cron(p, |c| c.minutes |= 1 << 60)
    }),
    rule("a time of a schedule that does not exist", |p| {
        cron(p, |c| c.hours |= 1 << 24)
    }),
    rule("a time of a schedule that does not exist", |p| {
        cron(p, |c| c.days |= 1)
    }),
    rule("a time of a schedule that does not exist", |p| {
        cron(p, |c| c.months |= 1 << 13)
    }),
    rule("a time of a schedule that does not exist", |p| {
        cron(p, |c| c.months |= 1)
    }),
    rule("a time of a schedule that does not exist", |p| {
        cron(p, |c| c.weekdays |= 1 << 7)
    }),
    rule("a schedule that no time fulfils", |p| {
        cron(p, |c| c.minutes = 0)
    }),
    rule("a schedule that no time fulfils", |p| {
        cron(p, |c| c.weekdays = 0)
    }),
    rule("a default of `env` that is computed", |p| {
        plan!(p, Env, p.n.carrier_url).default = Some(DefaultValue::Computed(FuncId(0)));
        on(p.n.carrier_url)
    }),
    // Statements.
    rule("a condition on an operand that is no `bool`", |p| {
        let steps = &mut plan!(p, Statement, p.n.tree_page).steps;
        steps[0].fragments[1].when = When::If {
            operand: 2,
            is: true,
        };
        on(p.n.tree_page)
    }),
    rule("a condition on an operand that is no `bool`", |p| {
        // One that can be null is none either.
        let plan = plan!(p, Statement, p.n.tree_page);
        plan.signature.params[1].nullable = true;
        on(p.n.tree_page)
    }),
    rule("a fragment for a later page of what has no pages", |p| {
        let steps = &mut plan!(p, Statement, p.n.fell).steps;
        steps[0].fragments[1].when = When::Past;
        on(p.n.fell)
    }),
    rule("a fragment for a later page of what has no pages", |p| {
        // A part does not know what it is made for.
        plan!(p, Part, p.n.prunings_since).filter[0].when = When::Past;
        on(p.n.prunings_since)
    }),
    rule(POSITION, |p| {
        let steps = &mut plan!(p, Statement, p.n.fell).steps;
        let clause = Clause::Past;
        steps[0].fragments[1] = Fragment::always([Piece::Splice { operand: 0, clause }]);
        on(p.n.fell)
    }),
    rule(POSITION, |p| {
        for fragment in &mut plan!(p, Statement, p.n.pruning_page).steps[0].fragments {
            fragment.when = When::Always;
        }
        on(p.n.pruning_page)
    }),
    rule(POSITION, |p| {
        for fragment in &mut plan!(p, Statement, p.n.tree_page).steps[0].fragments {
            if fragment.when == When::Past {
                fragment.when = When::Enforced;
            }
        }
        on(p.n.tree_page)
    }),
    rule(POSITION, |p| {
        plan!(p, Part, p.n.prunings_since).filter[0] = Fragment::always([Piece::Parameter(2)]);
        on(p.n.prunings_since)
    }),
    rule(POSITION, |p| {
        plan!(p, Part, p.n.prunings_since).keys[0].value = [Piece::Parameter(2)].into();
        on(p.n.prunings_since)
    }),
    rule(POSITION, |p| {
        plan!(p, Part, p.n.prunings_since).keys[1].order = [Piece::Parameter(3)].into();
        on(p.n.prunings_since)
    }),
    rule("a value of each row that is not sent as an array", |p| {
        let steps = &mut plan!(p, Statement, p.n.insert_lines).steps;
        steps[0].parameters[3].stored.array = false;
        on(p.n.insert_lines)
    }),
    rule("a value of each row that is not sent as an array", |p| {
        let steps = &mut plan!(p, Statement, p.n.overview).steps;
        steps[1].parameters[0].stored.array = false;
        on(p.n.overview)
    }),
    rule(NO_INT, |p| {
        let Answer::Page { size, .. } = &mut plan!(p, Statement, p.n.tree_page).answer else {
            panic!("no page");
        };
        *size = 0;
        on(p.n.tree_page)
    }),
    rule(NO_INT, |p| {
        // There is a size, or there are no batches.
        plan!(p, Statement, p.n.labels).signature.params[0].nullable = true;
        on(p.n.labels)
    }),
    rule(NO_INT, |p| {
        plan!(p, Part, p.n.prunings_of_a_bed).limit = Some(0);
        on(p.n.prunings_of_a_bed)
    }),
    rule(NO_INT, |p| {
        plan!(p, Part, p.n.prunings_of_a_bed).offset = Some(1);
        on(p.n.prunings_of_a_bed)
    }),
    rule(NO_INT, |p| {
        let steps = &mut plan!(p, Statement, p.n.fell).steps;
        steps[0].parameters[1].value = Value::Limit(1);
        on(p.n.fell)
    }),
    rule(NO_INT, |p| {
        let steps = &mut plan!(p, Statement, p.n.fell).steps;
        steps[0].parameters[1].value = Value::Offset(1);
        on(p.n.fell)
    }),
    rule("a cursor that is no `str`", |p| {
        let Answer::Page { after, .. } = &mut plan!(p, Statement, p.n.tree_page).answer else {
            panic!("no page");
        };
        *after = 6;
        on(p.n.tree_page)
    }),
    rule(ONCE, |p| {
        let fragments = &mut plan!(p, Statement, p.n.pruning_page).steps[0].fragments;
        *fragments = [&fragments[..], &fragments[..1]].concat().into();
        on(p.n.pruning_page)
    }),
    rule(ONCE, |p| {
        // Inside of `sudo` there would be none.
        plan!(p, Statement, p.n.pruning_page).steps[0].fragments[0].when = When::Enforced;
        on(p.n.pruning_page)
    }),
    rule("clauses of two queries", |p| {
        let other = plan!(p, Statement, p.n.forget);
        other.signature.params = [other.signature.params[0]; 2].into();
        let mut pieces = other.steps[0].fragments[0].pieces.iter_mut();
        let last = pieces.rfind(|p| matches!(p, Piece::Splice { .. }));
        let Some(Piece::Splice { operand, .. }) = last else {
            panic!("no query");
        };
        *operand = 1;
        on(p.n.forget)
    }),
    // Statements that run an `sql` literal.
    rule(A_CLAUSE, |p| {
        for piece in &mut plan!(p, Statement, p.n.growth).steps[0].fragments[0].pieces {
            if let Piece::Splice { clause, .. } = piece {
                *clause = Clause::Where;
            }
        }
        on(p.n.growth)
    }),
    rule(A_CLAUSE, |p| {
        let clause = Clause::Limit;
        plan!(p, Part, p.n.since).from = [splice(clause)].into();
        on(p.n.since)
    }),
    rule(DATABASE, |p| {
        plan!(p, Statement, p.n.forget_all).on = None;
        on(p.n.forget_all)
    }),
    rule(DATABASE, |p| {
        p.literals[literals::FORGET_ALL.index()].database = None;
        on(p.n.forget_all)
    }),
    rule(DATABASE, |p| {
        plan!(p, Statement, p.n.fell).on = Some(0);
        on(p.n.fell)
    }),
    rule("refusals or steps beside the text of an `sql`", |p| {
        let refusals = plan!(p, Statement, p.n.fell).steps[0].refusals.clone();
        plan!(p, Statement, p.n.growth).steps[0].refusals = refusals;
        on(p.n.growth)
    }),
    rule("refusals or steps beside the text of an `sql`", |p| {
        let further = plan!(p, Statement, p.n.overview).steps[1].clone();
        let steps = &mut plan!(p, Statement, p.n.growth).steps;
        *steps = [steps[0].clone(), further].into();
        let parameters = &mut steps[1].parameters;
        parameters[0].value = Value::Operand(0);
        on(p.n.growth)
    }),
    rule(TERMINAL, |p| {
        plan!(p, Statement, p.n.growth).answer = Answer::First;
        on(p.n.growth)
    }),
    rule(TERMINAL, |p| {
        // Which table would it be?
        p.literals[literals::GROWTH.index()].terminal = SqlTerminal::One;
        plan!(p, Statement, p.n.growth).answer = Answer::One(Some(tables::TREE));
        on(p.n.growth)
    }),
    rule(TERMINAL, |p| {
        p.literals[literals::FORGET_ALL.index()].terminal = SqlTerminal::Fragment;
        on(p.n.forget_all)
    }),
    rule("the size of a page in what has no pages", |p| {
        let steps = &mut plan!(p, Statement, p.n.labels).steps;
        steps[0].parameters[3].value = Value::PageSize;
        on(p.n.labels)
    }),
    rule("keys of a step that is not an earlier one", |p| {
        let steps = &mut plan!(p, Statement, p.n.overview).steps;
        steps[1].parameters[0].value = Value::Keys { step: 1, column: 0 };
        on(p.n.overview)
    }),
    rule("rows of a step that is not a later one", |p| {
        for row in &mut plan!(p, Statement, p.n.overview).steps[0].rows {
            if let RowNode::Rows { step, .. } = row {
                *step = 0;
            }
        }
        on(p.n.overview)
    }),
    rule("a further step that reads nothing", |p| {
        plan!(p, Statement, p.n.overview).steps[1].rows = [].into();
        on(p.n.overview)
    }),
    rule("a row node that names itself or a later one", |p| {
        for (n, row) in (0..).zip(&mut plan!(p, Statement, p.n.tree_page).steps[0].rows) {
            if let RowNode::Record { fields, .. } = row {
                fields[0].1 = n;
            }
        }
        on(p.n.tree_page)
    }),
    rule("a statement without a step", |p| {
        plan!(p, Statement, p.n.fell).steps = [].into();
        on(p.n.fell)
    }),
    rule("an answer of rows that are not read", |p| {
        plan!(p, Statement, p.n.fell).answer = Answer::Rows;
        on(p.n.fell)
    }),
    // What a statement has of its own beside a query that it takes over.
    rule(TAKEN_OVER, |p| {
        let row = plan!(p, Statement, p.n.fell).steps[0].refusals[1].clone();
        plan!(p, Statement, p.n.pruning_page).steps[0].refusals = [row].into();
        on(p.n.pruning_page)
    }),
    rule(TAKEN_OVER, |p| {
        let row = plan!(p, Statement, p.n.forget).steps[0].rows.clone();
        plan!(p, Statement, p.n.pruning_page).steps[0].rows = row;
        on(p.n.pruning_page)
    }),
    rule(TAKEN_OVER, |p| {
        let further = plan!(p, Statement, p.n.overview).steps[1].clone();
        let steps = &mut plan!(p, Statement, p.n.pruning_page).steps;
        *steps = [steps[0].clone(), further].into();
        on(p.n.pruning_page)
    }),
    rule(
        "an order beside that of the query that is taken over",
        |p| {
            let Answer::Batches { order, .. } = plan!(p, Statement, p.n.labels).answer.clone()
            else {
                panic!("no batches");
            };
            *order_of(p, p.n.pruning_page) = order;
            on(p.n.pruning_page)
        },
    ),
    rule(
        "an order beside that of the query that is taken over",
        |p| {
            order_of(p, p.n.pruning_page).text = "id".into();
            on(p.n.pruning_page)
        },
    ),
    rule("a page or batches without an order", |p| {
        *order_of(p, p.n.tree_page) = Order::default();
        let steps = &mut plan!(p, Statement, p.n.tree_page).steps;
        for parameter in &mut steps[0].parameters {
            if let Value::Position(_) = parameter.value {
                parameter.value = Value::PageSize;
            }
        }
        on(p.n.tree_page)
    }),
    rule("a page or batches without an order", |p| {
        *order_of(p, p.n.labels) = Order::default();
        let steps = &mut plan!(p, Statement, p.n.labels).steps;
        steps[0].parameters[2].value = Value::Operand(0);
        on(p.n.labels)
    }),
    rule("a page without the names of its order", |p| {
        order_of(p, p.n.tree_page).text = "".into();
        on(p.n.tree_page)
    }),
    rule("a codec for a column that is no `jsonb`", |p| {
        let codec = p.codec_of(types::MEASURED);
        let steps = &mut plan!(p, Statement, p.n.fell).steps;
        steps[0].parameters[1].stored.json = Some(CodecId(codec.0));
        on(p.n.fell)
    }),
    rule("a `jsonb` without a codec", |p| {
        let steps = &mut plan!(p, Statement, p.n.fell).steps;
        steps[0].parameters[1].stored = Stored::of(ColumnType::Jsonb);
        on(p.n.fell)
    }),
    rule("a `jsonb` without a codec", |p| {
        // In a row that is read, which has the program in the same place.
        let rows = &mut plan!(p, Statement, p.n.find_bed).steps[0].rows;
        let RowNode::Column { stored, .. } = &mut rows[1] else {
            panic!("no column");
        };
        *stored = Stored::of(ColumnType::Jsonb);
        on(p.n.find_bed)
    }),
    // Query values: what their first part has, or an `Sql`.
    rule(FIRST_PART, |p| {
        plan!(p, Part, p.n.prunings_since).keys = [].into();
        plan!(p, Part, p.n.prunings_since).parameters = [].into();
        on(p.n.prunings_since)
    }),
    rule(FIRST_PART, |p| {
        plan!(p, Part, p.n.prunings_since).select = [].into();
        on(p.n.prunings_since)
    }),
    rule(FIRST_PART, |p| {
        plan!(p, Part, p.n.prunings_since).from = [].into();
        on(p.n.prunings_since)
    }),
    rule("a query that does not say which table it is about", |p| {
        plan!(p, Part, p.n.prunings_since).tables = [].into();
        on(p.n.prunings_since)
    }),
    rule(INSIDE, |p| {
        plan!(p, Part, p.n.prunings_of_a_bed).from = [splice(Clause::From)].into();
        on(p.n.prunings_of_a_bed)
    }),
    rule(INSIDE, |p| {
        plan!(p, Part, p.n.prunings_of_a_bed).filter = [splice(Clause::Where)].into();
        on(p.n.prunings_of_a_bed)
    }),
    rule(INSIDE, |p| {
        plan!(p, Part, p.n.prunings_of_a_bed).needs = [splice(Clause::Needs)].into();
        on(p.n.prunings_of_a_bed)
    }),
    rule(INSIDE, |p| {
        let part = plan!(p, Part, p.n.prunings_since);
        part.select[0].fragments = [splice(Clause::Select)].into();
        on(p.n.prunings_since)
    }),
    rule(INSIDE, |p| {
        let part = plan!(p, Part, p.n.prunings_since);
        part.keys[0].past = splice(Clause::Past).pieces;
        on(p.n.prunings_since)
    }),
    rule("a select that reads nothing", |p| {
        plan!(p, Part, p.n.prunings_since).select[0].rows = [].into();
        on(p.n.prunings_since)
    }),
    rule(ONLY_TEXT, |p| {
        plan!(p, Part, p.n.since).signature.params[0] = TypeId::INT.into();
        plan!(p, Part, p.n.since).limit = Some(0);
        on(p.n.since)
    }),
    rule(ONLY_TEXT, |p| {
        plan!(p, Part, p.n.since).signature.params[0] = TypeId::INT.into();
        plan!(p, Part, p.n.since).offset = Some(0);
        on(p.n.since)
    }),
    rule(ONLY_TEXT, |p| {
        let part = plan!(p, Part, p.n.since);
        part.filter = part.from.clone();
        on(p.n.since)
    }),
    rule(ONLY_TEXT, |p| {
        let part = plan!(p, Part, p.n.since);
        part.needs = part.from.clone();
        on(p.n.since)
    }),
    // Tables.
    rule("a table that is not in the order of the names", |p| {
        p.tables.swap(0, 1);
        Entry::Table(TableId(1))
    }),
    rule("a table that is not in the order of the names", |p| {
        let twice = p.tables[tables::TREE.index()].clone();
        p.tables.push(twice);
        Entry::Table(TableId(p.tables.len() as u32 - 1))
    }),
    rule("a table whose generated key is not its first column", |p| {
        p.tables[tables::BED.index()].columns.swap(0, 1);
        Entry::Table(tables::BED)
    }),
    rule("a `require` of a table without a number", |p| {
        for object in &mut p.tables[tables::TREE.index()].objects {
            if let ObjectKind::Require { number, .. } = &mut object.kind {
                *number = 0;
            }
        }
        Entry::Table(tables::TREE)
    }),
    rule("a key that can be null", |p| {
        p.tables[tables::BED.index()].columns[0].nullable = true;
        Entry::Table(tables::BED)
    }),
    rule("a key that can be null", |p| {
        p.tables[tables::GROWER.index()].columns[0].nullable = true;
        Entry::Table(tables::GROWER)
    }),
    rule("a declared key that is no `text` and no `bigint`", |p| {
        p.tables[tables::GROWER.index()].columns[0].column = ColumnType::Uuid;
        Entry::Table(tables::GROWER)
    }),
    rule(FOREIGN, |p| {
        let key = foreign_key(p);
        key.columns = [0].into();
        Entry::Table(tables::TREE)
    }),
    rule(FOREIGN, |p| {
        let key = foreign_key(p);
        key.columns = [key.columns[0], 0].into();
        Entry::Table(tables::TREE)
    }),
    rule(FOREIGN, |p| {
        let ObjectKind::Foreign { table, .. } = &mut foreign_key(p).kind else {
            panic!("no foreign key");
        };
        *table = tables::GROWER;
        Entry::Table(tables::TREE)
    }),
    rule("a deletion that makes a column null which cannot be", |p| {
        let ObjectKind::Foreign { delete, .. } = &mut foreign_key(p).kind else {
            panic!("no foreign key");
        };
        *delete = OnDelete::SetNull;
        Entry::Table(tables::TREE)
    }),
    rule(
        "a constraint for the cases of a column that has none",
        |p| {
            p.tables[tables::TREE.index()].columns[4].cases = [].into();
            Entry::Table(tables::TREE)
        },
    ),
    // Literals.
    rule("columns of what reads no rows", |p| {
        let columns = p.literals[literals::GROWTH.index()].columns.clone();
        p.literals[literals::FORGET_ALL.index()].columns = columns;
        Entry::Literal(literals::FORGET_ALL)
    }),
    rule("columns of what reads no rows", |p| {
        let columns = p.literals[literals::GROWTH.index()].columns.clone();
        p.literals[literals::RECENT.index()].columns = columns;
        Entry::Literal(literals::RECENT)
    }),
    rule("a scalar without its one column", |p| {
        p.literals[literals::RECENT_TREES.index()].columns[0].required = false;
        Entry::Literal(literals::RECENT_TREES)
    }),
    rule("a scalar without its one column", |p| {
        // The statement that runs it reads the column, so it has to go.
        plan!(p, Statement, p.n.recent_trees).literal = None;
        p.literals[literals::RECENT_TREES.index()].columns = [].into();
        Entry::Literal(literals::RECENT_TREES)
    }),
    rule("an `sql` literal that is a part of itself", |p| {
        let back = SqlPiece::Splice(Some(literals::RECENT_TREES));
        p.literals[literals::RECENT.index()].pieces = [back].into();
        Entry::Literal(literals::RECENT)
    }),
];

/// One more input of a route or of a socket route.
fn add_input(p: &mut Parts, id: PlanId, source: Source) -> Entry {
    let endpoint = match &mut p.plans[id.index()] {
        Plan::Route(plan) => &mut plan.endpoint,
        Plan::Socket(plan) => &mut plan.endpoint,
        other => panic!("a {}", other.kind()),
    };
    let more = Input {
        name: "more".into(),
        ty: TypeId::STR.into(),
        source,
        default: None,
    };
    endpoint.inputs = endpoint.inputs.iter().cloned().chain([more]).collect();
    on(id)
}

/// What the page for a form of a route takes.
fn form(p: &mut Parts, inputs: Box<[u32]>) -> Entry {
    let invalid = &mut plan!(p, Route, p.n.rename).invalid;
    invalid.as_mut().unwrap().inputs = inputs;
    on(p.n.rename)
}

/// The method that a form is sent with.
fn action(p: &mut Parts, verb: Verb) -> Entry {
    for piece in &mut plan!(p, Markup, p.n.tree_line).pieces {
        if let MarkupPiece::Attribute { kind, .. } = piece
            && let AttributeKind::Action(with) = kind
        {
            *with = verb;
        }
    }
    on(p.n.tree_line)
}

/// A program that is no more than the one of this type.
fn behind(p: &mut Parts, ty: TypeId) -> CodecId {
    let program = CodecId(p.codec_of(ty).0);
    let place = plan!(p, Codec, program).place.clone();
    let plan = CodecPlan {
        nodes: [Node::new(ty, Shape::Program(program))].into(),
        place,
    };
    p.plans.push(plan.into());
    CodecId(p.plans.len() as u32 - 1)
}

/// The fields of a record, of an error, or of the first case of an enum.
fn fields(p: &mut Parts, id: CodecId) -> &mut [Field] {
    match &mut plan!(p, Codec, id).nodes.last_mut().unwrap().shape {
        Shape::Record(fields) | Shape::Error { fields, .. } => fields,
        Shape::Enum(cases) => &mut cases[0].fields,
        _ => panic!("no fields"),
    }
}

fn status(p: &mut Parts, is: u16) -> Entry {
    let sold_out = plan!(p, Codec, p.n.sold_out);
    let Shape::Error { status, .. } = &mut sold_out.nodes.last_mut().unwrap().shape else {
        panic!("no error");
    };
    *status = is;
    on(p.n.sold_out)
}

const fn numeric(scale: u8) -> ColumnType {
    ColumnType::Numeric { scale: Some(scale) }
}

/// This clause of the first operand.
fn splice(clause: Clause) -> Fragment {
    Fragment::always([Piece::Splice { operand: 0, clause }])
}

/// The one of `Tree`.
fn foreign_key(p: &mut Parts) -> &mut Object {
    let mut objects = p.tables[tables::TREE.index()].objects.iter_mut();
    let is = |o: &&mut Object| matches!(o.kind, ObjectKind::Foreign { .. });
    objects.find(is).unwrap()
}

/// The order of a page or of batches.
fn order_of(p: &mut Parts, id: StatementId) -> &mut Order {
    match &mut plan!(p, Statement, id).answer {
        Answer::Page { order, .. } | Answer::Batches { order, .. } => order,
        _ => panic!("no order"),
    }
}

fn cron(p: &mut Parts, change: fn(&mut Cron)) -> Entry {
    let id = p.n.schedules[1];
    let Every::Cron(cron) = &mut plan!(p, Schedule, id).every else {
        panic!("no times");
    };
    change(cron);
    on(id)
}

#[test]
fn the_example_keeps_the_rules() {
    let plans = Parts::new().together();
    assert_eq!(plans, nursery().plans);
    assert_eq!(plans.check(&COUNTS), Ok(()));
}

#[test]
fn what_breaks_a_rule_is_refused() {
    let mut wrong = Vec::new();
    for case in INDICES.iter().chain(RULES) {
        let mut parts = Parts::new();
        let entry = (case.change)(&mut parts);
        let error = parts.together().check(&COUNTS).err();
        let found = error.map(|e| (e.entry, e.problem));
        if found != Some((entry, case.problem)) {
            wrong.push(((entry, case.problem), found));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// What looks like a fault and is none.
#[test]
fn what_keeps_the_rules_is_taken() {
    let changes: &[fn(&mut Parts)] = &[
        // A client function can send the end of a path, and one value twice.
        |p| plan!(p, Client, p.n.quote).path[1] = Segment::Rest(0),
        |p| {
            let path = [Segment::Param(0), Segment::Param(0)];
            plan!(p, Client, p.n.quote).path = path.into();
        },
        // The longest names that the database keeps. In the program there may
        // be longer ones.
        |p| {
            let bed = &mut p.tables[tables::BED.index()];
            bed.stored = "x".repeat(63).into();
            bed.columns[1].stored = "x".repeat(63).into();
            bed.columns[1].name = "x".repeat(64).into();
            bed.objects[0].name = "x".repeat(63).into();
        },
        // Batches have no cursor that would be signed.
        |p| order_of(p, p.n.labels).text = "".into(),
        // A change that nobody may be refused reads nothing.
        |p| {
            let change = plan!(p, Statement, p.n.fell);
            change.answer = Answer::Done;
            change.steps[0].rows = [].into();
            change.steps[0].refusals = [].into();
        },
        // One condition of a query, or none.
        |p| plan!(p, Part, p.n.prunings_since).filter = [].into(),
        // An `sql` value of nothing.
        |p| {
            plan!(p, Part, p.n.since).from = [].into();
            plan!(p, Part, p.n.since).parameters = [].into();
        },
        // One name for a job and an event, for functions of two clients, for a
        // table here and one of a package, in two programs, in two cases.
        |p| plan!(p, Job, p.n.tally).name = "orders.Measured".into(),
        |p| {
            plan!(p, Client, p.n.track).client = "tidy:carrier".into();
            plan!(p, Client, p.n.track).function = "quote".into();
        },
        |p| {
            let bed = &p.tables[tables::BED.index()];
            let theirs = Table {
                name: "tidy:Bed".into(),
                stored: "tidy_bed".into(),
                ..bed.clone()
            };
            p.tables.push(theirs);
        },
        |p| {
            let say = p.codec_of(types::SAY);
            let Shape::Enum(cases) = &mut plan!(p, Codec, say).nodes.last_mut().unwrap().shape
            else {
                panic!("no enum");
            };
            cases[1].fields = cases[0].fields.clone();
        },
        // Two calls of `env` for one variable.
        |p| plan!(p, Env, p.n.carrier_key).name = "CARRIER_URL".into(),
        // `type` is a name for a field of a record, and `message` one for that
        // of an error.
        |p| fields(p, p.n.branch)[0].name = "type".into(),
        |p| fields(p, p.n.sold_out)[0].name = "message".into(),
        |p| {
            status(p, 400);
        },
        |p| {
            status(p, 599);
        },
        // The end of a path: with a program or without.
        |p| {
            plan!(p, Route, p.n.echo).endpoint.inputs[0].source = Source::PathRest;
        },
        |p| plan!(p, Route, p.n.echo).endpoint.path[1] = Segment::Param(0),
        // Nobody is asked, or a condition alone.
        |p| plan!(p, Route, p.n.bed_page).endpoint.guards = [].into(),
        |p| {
            let guards = &mut plan!(p, Route, p.n.bed_page).endpoint.guards;
            *guards = [guards[0], guards[0]].into();
        },
        // Whole bodies.
        |p| {
            plan!(p, Route, p.n.rename).endpoint.inputs[1].source = Source::JsonBody;
            plan!(p, Route, p.n.rename).invalid = None;
        },
        |p| {
            let route = plan!(p, Route, p.n.order);
            assert!(!route.transaction);
            route.endpoint.inputs[0].source = Source::RawBody;
        },
        // A `get` that is not safe is as any other route that is not, but for
        // the record, and it can have a body that is taken as it is.
        |p| {
            let route = plan!(p, Route, p.n.trees);
            route.safe = false;
            route.transaction = true;
            route.idempotent = true;
        },
        |p| {
            plan!(p, Route, p.n.echo).safe = false;
            add_input(p, p.n.echo.into(), Source::JsonBody);
        },
        // A page for the query string that does not fit.
        |p| {
            let route = plan!(p, Route, p.n.trees);
            route.invalid = Some(Invalid {
                page: route.handler,
                inputs: [0, 1].into(),
            });
        },
        // Streams.
        |p| plan!(p, Result, p.n.labels_result).row = ResultRow::Stream(Content::Html),
        |p| plan!(p, Result, p.n.labels_result).row = ResultRow::Stream(Content::Bytes),
        |p| {
            plan!(p, Socket, p.n.live).incoming = Content::Bytes;
            plan!(p, Socket, p.n.live).message_ids = [].into();
            plan!(p, Socket, p.n.live).outgoing = Content::Bytes;
        },
        |p| plan!(p, Client, p.n.quote).answer = ClientAnswer::Value(Content::Text),
        |p| plan!(p, Client, p.n.quote).answer = ClientAnswer::Value(Content::Bytes),
        |p| plan!(p, Client, p.n.track).answer = ClientAnswer::Stream(Content::Bytes),
        // The record of a socket route is in the query string.
        |p| {
            let wanted = plan!(p, Route, p.n.trees).endpoint.inputs[1].source;
            let species = plan!(p, Route, p.n.trees).endpoint.ids.clone();
            add_input(p, p.n.live.into(), wanted);
            plan!(p, Socket, p.n.live).endpoint.ids = species;
        },
        // An `id` of a table that has no policy is taken as it is. So is the
        // one that finds a row, which has the policy of its own statement.
        |p| {
            p.tables[tables::SPECIES.index()].policies.read = false;
            plan!(p, Route, p.n.trees).endpoint.ids = [].into();
            plan!(p, Route, p.n.order).endpoint.ids = [].into();
        },
        |p| p.tables[tables::BED.index()].policies.read = true,
        // One that a program reaches through another is resolved too.
        |p| plan!(p, Socket, p.n.live).incoming = Content::Json(behind(p, types::SAY)),
        // What a program names that has no `id`, or one of no policy.
        |p| {
            let branch = behind(p, types::BRANCH);
            add_input(p, p.n.echo.into(), Source::Query(branch));
        },
        // Client functions.
        |p| {
            plan!(p, Client, p.n.book).idempotent = false;
            plan!(p, Client, p.n.book).verb = Verb::Patch;
        },
        |p| plan!(p, Client, p.n.book).retries = Setting::Startup(LetId(0)),
        |p| {
            plan!(p, Client, p.n.book).idempotent = false;
            plan!(p, Client, p.n.book).verb = Verb::Put;
            plan!(p, Client, p.n.book).retries = Setting::Known(3);
        },
        |p| {
            plan!(p, Client, p.n.track).verb = Verb::Delete;
            plan!(p, Client, p.n.track).retries = Setting::Startup(LetId(0));
        },
        |p| {
            plan!(p, Client, p.n.quote).verb = Verb::Post;
            plan!(p, Client, p.n.quote).retries = Setting::Known(0);
        },
        // Markup: a document whose first tag has a hole or no attribute, and
        // one after a hole that may write nothing.
        |p| {
            plan!(p, Markup, p.n.page).pieces[0] = MarkupPiece::Constant("<html".into());
        },
        |p| {
            plan!(p, Markup, p.n.page).pieces[0] = MarkupPiece::Constant("<html><p>".into());
        },
        |p| {
            let page = plan!(p, Markup, p.n.page);
            let hole = MarkupPiece::Content {
                operand: 6,
                escape: Escape::Markup,
                scale: None,
            };
            page.pieces = [hole].iter().chain(&page.pieces).cloned().collect();
        },
        |p| {
            let mut pieces = plan!(p, Markup, p.n.tree_line).pieces.iter_mut();
            let Some(MarkupPiece::Attribute { value, .. }) = pieces.nth(5) else {
                panic!("no attribute");
            };
            *value = HoleValue::Asset("office.css".into());
        },
        |p| {
            action(p, Verb::Put);
        },
        |p| {
            let tag = plan!(p, Markup, p.n.price_tag);
            let MarkupPiece::Content { scale, .. } = &mut tag.pieces[3] else {
                panic!("no content");
            };
            *scale = Some(18);
        },
        |p| p.tables[tables::SPECIES.index()].columns[3].column = numeric(18),
        |p| plan!(p, Schedule, p.n.schedules[0]).every = Every::Interval(1_000_000),
        // Statements.
        |p| plan!(p, Statement, p.n.tree_page).signature.params[5].nullable = false,
        |p| {
            // A page without its limit counts from its operand.
            let steps = &mut plan!(p, Statement, p.n.tree_page).steps;
            steps[0].parameters[7].value = Value::Limit(6);
        },
        |p| plan!(p, Part, p.n.prunings_since).keys[0].value = [Piece::Parameter(0)].into(),
        |p| plan!(p, Part, p.n.since).from = [splice(Clause::From)].into(),
        |p| {
            // An `sql` literal can have two others inside.
            let growth = plan!(p, Statement, p.n.growth);
            growth.signature.params = [&growth.signature.params[..], &[types::SQL.into()]]
                .concat()
                .into();
            let clause = Clause::From;
            let second = Fragment::always([Piece::Splice { operand: 2, clause }]);
            let fragments = &mut growth.steps[0].fragments;
            *fragments = [fragments[0].clone(), second].into();
        },
        |p| {
            let codec = CodecId(p.codec_of(types::MEASURED).0);
            let steps = &mut plan!(p, Statement, p.n.fell).steps;
            let json = Some(codec);
            steps[0].parameters[1].stored = Stored {
                json,
                ..Stored::of(ColumnType::Jsonb)
            };
        },
        // A column that may be missing.
        |p| p.literals[literals::GROWTH.index()].columns[2].required = false,
        // Tables.
        |p| p.tables[tables::GROWER.index()].columns[0].column = ColumnType::Bigint,
        |p| {
            p.tables[tables::TREE.index()].columns[1].nullable = true;
            let ObjectKind::Foreign { delete, .. } = &mut foreign_key(p).kind else {
                panic!("no foreign key");
            };
            *delete = OnDelete::SetNull;
        },
    ];
    for (n, change) in changes.iter().enumerate() {
        let mut parts = Parts::new();
        change(&mut parts);
        let plans = parts.together();
        assert!(plans != nursery().plans, "change {n} changes nothing");
        assert_eq!(plans.check(&COUNTS), Ok(()), "change {n}");
    }
}

/// All the names that an error has without a declaration.
#[test]
fn names_that_no_field_of_an_error_has() {
    for name in ["status", "name", "type", "title", "detail", "instance"] {
        let mut p = Parts::new();
        let sold_out = p.n.sold_out;
        fields(&mut p, sold_out)[0].name = name.into();
        let error = p.together().check(&COUNTS).unwrap_err();
        let what = "a field of an error with a name that every error has";
        assert_eq!(error.problem, Problem::Rule(what), "{name}");
    }
}

/// A plan that is only reserved is the one thing that parts cannot have.
#[test]
fn a_reserved_plan_is_refused() {
    let mut plans = nursery().plans;
    let id = plans.reserve::<CodecPlan>();
    let error = plans.check(&COUNTS).unwrap_err();
    assert_eq!(error.entry, on(id));
    assert_eq!(error.problem, Problem::Rule(RESERVED));
    let twin = plans.codec(nursery().branch).unwrap().clone();
    plans.define(id, twin);
    assert_eq!(plans.check(&COUNTS), Ok(()));
}

const RESERVED: &str = "a plan that is reserved and not defined";

/// The cases above are for all that the check can say.
#[test]
fn no_rule_is_without_a_case() {
    let sources = [
        include_str!("../src/check/mod.rs"),
        include_str!("../src/check/codec.rs"),
        include_str!("../src/check/data.rs"),
        include_str!("../src/check/web.rs"),
        include_str!("../src/check/work.rs"),
    ];
    let code = sources.iter().flat_map(|s| s.lines());
    let code = code.filter(|l| !l.trim_start().starts_with("//"));
    let quoted = code.flat_map(|l| l.split('"').skip(1).step_by(2));
    // Those that hold a value are for `Display`.
    let said: BTreeSet<&str> = quoted.filter(|q| !q.contains('{')).collect();

    let cases = INDICES.iter().chain(RULES).map(|c| match c.problem {
        Problem::Index { what, .. } | Problem::Rule(what) => what,
    });
    let tried: BTreeSet<&str> = cases.chain([RESERVED]).collect();
    assert_eq!(said, tried);
}

/// The counts are not more than the example needs.
#[test]
fn each_count_matters() {
    let plans = nursery().plans;
    type Of = fn(&mut Counts) -> &mut u32;
    let fewer: [(&str, Of); 6] = [
        ("type", |c| &mut c.types),
        ("function", |c| &mut c.functions),
        ("constant", |c| &mut c.constants),
        ("let", |c| &mut c.lets),
        ("context", |c| &mut c.contexts),
        ("pattern", |c| &mut c.patterns),
    ];
    for (what, count) in fewer {
        let mut counts = COUNTS;
        *count(&mut counts) -= 1;
        let found = u64::from(*count(&mut counts));
        let error = plans.check(&counts).unwrap_err();
        assert_eq!(error.problem, Problem::Index { what, found });
    }
}

#[test]
fn an_error_says_where_and_what() {
    let mut parts = Parts::new();
    let entry = (INDICES[0].change)(&mut parts);
    let Entry::Plan(id) = entry else {
        panic!("no plan");
    };
    let error = parts.together().check(&COUNTS).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("plan {id}: there is no type 1000")
    );
    let error: Box<dyn std::error::Error> = Box::new(error);
    assert!(error.source().is_none());
}

/// Nothing is there at first, and that keeps every rule.
#[test]
fn no_plans_keep_the_rules() {
    assert_eq!(Plans::new().check(&Counts::default()), Ok(()));
}
