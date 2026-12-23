//! Every rule of the check, broken once: the example with one thing changed.

use std::collections::BTreeSet;

use ryo_plan::check::{Entry, Problem};
use ryo_plan::client::SentAs;
use ryo_plan::codec::{Check, CodecPlan, Node, Presence, Shape};
use ryo_plan::common::{DefaultValue, Setting, Ty};
use ryo_plan::examples::names::{literals, tables, types};
use ryo_plan::examples::{COUNTS, Nursery, nursery};
use ryo_plan::id::{
    CodecId, ConstId, ContextId, EventId, FuncId, JobId, LetId, PatternId, PlanId, ResultId, SqlId,
    StatementId, TableId, TypeId,
};
use ryo_plan::literal::{SqlLiteral, SqlPiece};
use ryo_plan::markup::{HoleValue, MarkupPiece};
use ryo_plan::route::{Guard, Segment, Source};
use ryo_plan::statement::{Answer, Clause, Fragment, Order, Piece, RowError, RowNode, Value, When};
use ryo_plan::table::{ObjectKind, Table, TableKey};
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
        steps[0].parameters[0].value = Value::Position(NOWHERE);
        on(p.n.tree_page)
    }),
    index("order key", |p| {
        plan!(p, Part, p.n.prunings_since).parameters[0].value = Value::Position(NOWHERE);
        on(p.n.prunings_since)
    }),
];

const TAKEN_OVER: &str = "rows, refusals or steps beside those of the query that is taken over";
const FIRST_PART: &str = "a query without a select list, a table and the key of it";
const ONLY_TEXT: &str = "an `sql` value that has more than its text";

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
    // Paths.
    rule("a segment of a path for a value that is not one", |p| {
        plan!(p, Route, p.n.trees).endpoint.path[2] = Segment::Param(1);
        on(p.n.trees)
    }),
    rule("a segment of a path for a value that is not one", |p| {
        plan!(p, Route, p.n.trees).endpoint.path[2] = Segment::Rest(0);
        on(p.n.trees)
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
    // Schedules and `env`.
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
    rule("a position to go on from in what has no pages", |p| {
        let steps = &mut plan!(p, Statement, p.n.fell).steps;
        let clause = Clause::Past;
        steps[0].fragments[1] = Fragment::always([Piece::Splice { operand: 0, clause }]);
        on(p.n.fell)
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
    rule("a select that reads nothing", |p| {
        plan!(p, Part, p.n.prunings_since).select[0].rows = [].into();
        on(p.n.prunings_since)
    }),
    rule(ONLY_TEXT, |p| {
        plan!(p, Part, p.n.since).limit = Some(0);
        on(p.n.since)
    }),
    rule(ONLY_TEXT, |p| {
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
    // Literals.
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
    let changes: [fn(&mut Parts); 6] = [
        // A client function can send the end of a path, and one value twice.
        |p| plan!(p, Client, p.n.quote).path[1] = Segment::Rest(0),
        |p| {
            let path = [Segment::Param(0), Segment::Param(0)];
            plan!(p, Client, p.n.quote).path = path.into();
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
    ];
    for (n, change) in changes.into_iter().enumerate() {
        let mut parts = Parts::new();
        change(&mut parts);
        let plans = parts.together();
        assert!(plans != nursery().plans, "change {n} changes nothing");
        assert_eq!(plans.check(&COUNTS), Ok(()), "change {n}");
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
