//! The check of plans: whether everything that they name is there, and
//! whether each keeps the rules of its type.
//!
//! [`Plans::check`] is made when an image is written and when one is read.
//! After it, whoever executes a plan can look up what it names without
//! asking whether it is there, and can go over nodes, rows and literals
//! without a guard against a circle.
//!
//! What is refused is what nobody could execute, and what two runtimes would
//! execute differently. It takes time in proportion to the plans, but for the
//! sorting of names. The checker of the language finds most of it in the
//! source and says so there: here it is a fault of whoever made the plans.
//!
//! # The rules
//!
//! - Every index has its thing: of the image's types, functions, constants,
//!   `let`s, contexts and patterns, how many there are is told by [`Counts`].
//!   The id of a plan names one of the kind that it says, and [`Use::plan`] a
//!   statement or a part. No plan is reserved and not defined.
//! - An operand is one of the signature's parameters, and a signature has at
//!   most [`MAX_RESULTS`] results.
//! - A name is not empty. That is the names of files, fields, cases, errors,
//!   inputs, tables, columns, constraints, queues and so on, and each segment
//!   of a path. The column of a scalar `sql` literal need not have one. What is
//!   a text for people (a message, a type as it is written) or part of a
//!   statement may be empty.
//! - No two things of one kind have one name, where the name is what tells them
//!   apart: the fields of a record, of a case and of an error, the cases of an
//!   enum, the inputs of a route, the values that a client function sends, the
//!   columns that an `sql` literal reads, the columns of a table, in the program
//!   and in the database, its constraints and indexes, the tables in the
//!   database; and among all plans the jobs, the handlers, the events, the
//!   topics, and the functions of a client. *Interim:* a client therefore has no
//!   two functions of one name, whatever their parameters are. Two calls of
//!   `env` may read one variable.
//! - A name in the database has 63 bytes at most (§17.8(1)). It would cut a
//!   longer one off, and not say so. *Interim:* that holds for the names of
//!   constraints and indexes too, which are made of others.
//! - No number of digits after the point is above 18, wherever one stands.
//! - *Codec programs.* There is a node. A node names earlier ones. No program
//!   consists of itself: from a root that is a [`Shape::Program`], and so on
//!   from root to root, one gets to a root that is none. The status of an error
//!   is 400 to 599, and none of its fields has the name of what every error
//!   has. No field of a case is called `type`.
//! - *Paths.* A segment names an input that comes from the path, a
//!   [`Segment::Rest`](crate::route::Segment::Rest) one that can be the rest of
//!   it, and each such input is named by a segment, *interim* by one only.
//!   Nothing follows the rest. In a client function a value that goes into the
//!   path is named by segments of either sort, also by several.
//! - *Routes and socket routes.* No [`Guard::Require`] follows a context. There
//!   is at most one input that is a record or a whole body. A record is that of
//!   the query string in a `get` and in a socket route, and that of the body
//!   elsewhere. A safe route has no body, a transaction no
//!   [`Source::RawBody`], and a socket route has none of the bodies, but the
//!   one [`Source::Connection`], which no other route has. Only a `get` is safe,
//!   and what is safe is neither a transaction nor idempotent. Only what is
//!   safe has a `cache`. Only a route with a record has a page for a form that
//!   does not fit, and it takes all inputs in their order.
//! - *Ids.* [`Endpoint::ids`] and [`SocketPlan::message_ids`] name each table
//!   once, and only tables that have a read policy. They name every such table
//!   of which a program of an input, or of a message, has a [`Shape::Id`]
//!   itself. If they are empty, the programs that it names have none either,
//!   nor those that these name.
//! - *Contents.* What a [`Content`] can be is said there for each place.
//! - *Client functions.* One sends as many values as it has operands. Only a
//!   `post`, a `put` and a `patch` have a body, and one, and only a `get` and a
//!   `delete` a record in the query string. A `post` and a `patch` that are not
//!   idempotent are not tried again.
//! - *Statements and parts.* There is a step. A piece names a parameter of its
//!   step or part. The operand of a condition is a `bool`. A row node names
//!   earlier ones, [`RowNode::Rows`](crate::statement::RowNode::Rows) a later
//!   step, and [`Value::Keys`](crate::statement::Value::Keys) an earlier one. A
//!   step after the first reads something, and so does the first if the answer
//!   is made of rows, unless it splices a select list in. A page or batches are
//!   what [`When::Past`](crate::statement::When::Past) and
//!   [`Clause::Past`](crate::statement::Clause::Past) need, a page is what
//!   [`Value::PageSize`](crate::statement::Value::PageSize) needs, and a
//!   position is that of a key that there is. It is used only where there is
//!   one: in a fragment that is sent [`When::Past`](crate::statement::When::Past),
//!   and in the `past` and the `same` of a key. A `jsonb` has a codec program,
//!   and nothing else has one. A value for every row is sent as an array. A
//!   limit, an offset and a size are an `int`, and a cursor is a `str`.
//! - *An order.* A page and batches have the keys of one, and a page has their
//!   names, for its cursor. If a select list is spliced in, the query that has
//!   it gives all of this, and the statement has no order, rows, refusals or
//!   further steps of its own.
//! - *Splices.* A statement splices clauses of one query, and its select list
//!   once and always. The text of an `Sql`, and a statement that runs an `sql`
//!   literal, splice the [`Clause::From`](crate::statement::Clause::From) of
//!   others, and a part splices nothing else.
//! - *Query values.* A part that goes on from no other has a select list, a
//!   table, in its text and in the list of its tables, and a key, or it is an
//!   `Sql` and has a text and nothing else that a clause is made of. A select
//!   list reads something.
//! - *Statements that run an `sql` literal.* The columns of the step are the
//!   literal's. There is no other step and no refusal, and the answer is that of
//!   the terminal. *Interim:* such a statement goes to another database if its
//!   literal names one, and no other statement does.
//! - *Markup.* A constant is not empty, and does not follow another. It is a
//!   document if [`MarkupPlan::document`] would say so of its pieces. Only a
//!   form that is sent with another method than `get` and `post` has an
//!   [`AttributeKind::Action`]. A file of the assets stands where an address
//!   does.
//! - *The rest.* The default of an `env` is a constant. A schedule waits for a
//!   second at least. The sets of a [`Cron`](crate::work::Cron) hold what they
//!   may, and something.
//! - *Tables* stand in the order of their names. If the key is generated, its
//!   column is the first, and is a `uuid`; one that is declared is a `text` or a
//!   `bigint`. It cannot be null. A foreign key is about one column, which names
//!   the same table, and which can be null if a deletion makes it so. Only a
//!   column with cases has a constraint for them. A `require` has a number from
//!   1.
//! - *Literals.* A scalar has one column, which has to be there. What reads
//!   nothing has none. No literal is spliced into itself, through others or
//!   directly.
//!
//! # What is not looked at
//!
//! What needs the types of operands and functions, or the source, is left to
//! the verifier of lowering, which has both:
//!
//! - whether a function takes what it is given, and gives what is expected;
//! - whether a node of a codec program or of a row fits its type, whether
//!   [`Field::field`] is one of its fields, and whether a column that may be
//!   missing is that of a field that may;
//! - whether an operand that is spliced is a query or an `Sql`, whether one of a
//!   [`Value::Field`](crate::statement::Value::Field) is a list of records, and
//!   whether a part gives the type of its base;
//! - which columns a text of ours has, unless it is that of an `sql` literal;
//! - whether [`Endpoint::ids`] and [`SocketPlan::message_ids`], if they are not
//!   empty, name the tables of all `id`s that a program reaches only through
//!   another: that takes more time than there are plans. One that is left out
//!   lets an `id` through that the caller must not use, so the verifier has to
//!   look;
//! - whether the retries, the backoff, the limits and the times of routes, jobs
//!   and client functions are sensible numbers. *Interim:* a negative literal is
//!   refused when the program is built, and a negative value of a `let` ends its
//!   start;
//! - whether two that state a rate limit share a [`RateLimit::scope`];
//! - whether a name says the package that it has to say ([`crate::work`]).
//!
//! [`Plans::check`]: crate::Plans::check
//! [`Use::plan`]: crate::route::Use::plan
//! [`MAX_RESULTS`]: crate::common::MAX_RESULTS
//! [`Guard::Require`]: crate::route::Guard::Require
//! [`Source::RawBody`]: crate::route::Source::RawBody
//! [`Source::Connection`]: crate::route::Source::Connection
//! [`Endpoint::ids`]: crate::route::Endpoint::ids
//! [`SocketPlan::message_ids`]: crate::route::SocketPlan::message_ids
//! [`RateLimit::scope`]: crate::route::RateLimit::scope
//! [`MarkupPlan::document`]: crate::markup::MarkupPlan::document
//! [`AttributeKind::Action`]: crate::markup::AttributeKind::Action
//! [`Field::field`]: crate::codec::Field::field

use core::fmt;

use crate::codec::Shape;
use crate::common::{Content, DefaultValue, MAX_RESULTS, Place, Setting, Signature, Ty};
use crate::id::{
    CodecId, ConstId, ContextId, EventId, FuncId, JobId, LetId, PatternId, PlanId, ResultId, SqlId,
    StatementId, TableId, TypeId,
};
use crate::literal::SqlPiece;
use crate::plans::{Plan, PlanKind, Plans};

mod codec;
mod data;
mod web;
mod work;

/// How many of each thing an image has that plans name.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Counts {
    /// Types, the built-in ones too.
    pub types: u32,
    /// Functions.
    pub functions: u32,
    /// Constants.
    pub constants: u32,
    /// Top-level `let`s.
    pub lets: u32,
    /// Contexts.
    pub contexts: u32,
    /// Patterns.
    pub patterns: u32,
}

/// Why plans are refused, and which one it is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct PlanError {
    /// What is wrong.
    pub entry: Entry,
    /// What is wrong with it.
    pub problem: Problem,
}

/// An entry of one of the lists of [`Plans`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Entry {
    /// A plan.
    Plan(PlanId),
    /// A table.
    Table(TableId),
    /// An `sql` literal.
    Literal(SqlId),
}

/// What is wrong with an entry.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Problem {
    /// An index that names nothing.
    Index {
        /// What it should name.
        what: &'static str,
        /// The index.
        found: u64,
    },
    /// A rule that is broken.
    Rule(&'static str),
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Entry::Plan(p) => write!(f, "plan {p}"),
            Entry::Table(t) => write!(f, "table {t}"),
            Entry::Literal(s) => write!(f, "literal {s}"),
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::Index { what, found } => write!(f, "there is no {what} {found}"),
            Problem::Rule(what) => f.write_str(what),
        }
    }
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.entry, self.problem)
    }
}

impl std::error::Error for PlanError {}

type Checked = Result<(), Problem>;

/// Refuses what breaks a rule.
fn rule(holds: bool, what: &'static str) -> Checked {
    if holds {
        Ok(())
    } else {
        Err(Problem::Rule(what))
    }
}

/// Refuses the index `n` of something of which there are `count`.
fn there(what: &'static str, n: u32, count: usize) -> Checked {
    if (n as usize) < count {
        Ok(())
    } else {
        Err(Problem::Index {
            what,
            found: u64::from(n),
        })
    }
}

fn named(name: &str) -> Checked {
    rule(!name.is_empty(), "a name that is empty")
}

fn all_named(names: &[Box<str>]) -> Checked {
    names.iter().try_for_each(|n| named(n))
}

/// Refuses a thing that is there twice.
fn distinct<T: Ord>(all: impl Iterator<Item = T>, what: &'static str) -> Checked {
    if all.size_hint().1.is_some_and(|most| most < 2) {
        return Ok(());
    }
    let mut all: Vec<T> = all.collect();
    all.sort_unstable();
    rule(all.windows(2).all(|two| two[0] != two[1]), what)
}

/// Refuses more digits after the point than a `decimal` has.
fn scale(digits: Option<u8>) -> Checked {
    let what = "more than 18 digits after the point";
    rule(digits.is_none_or(|n| n <= 18), what)
}

/// What the rules of one entry compare it with.
struct Checker<'a> {
    plans: &'a Plans,
    counts: &'a Counts,
    /// What follows from the codec programs.
    read_ids: ReadIds,
}

/// Of which tables with a read policy the codec programs have `id`s. Both
/// lists have an entry for each plan.
struct ReadIds {
    /// Those of which a program has a node itself, each once.
    own: Vec<Vec<TableId>>,
    /// Whether there is any, in the program or in one to which it leads.
    any: Vec<bool>,
}

impl ReadIds {
    fn of(plans: &Plans) -> ReadIds {
        let has_policy = |t: &TableId| plans.table(*t).is_some_and(|t| t.policies.read);
        let mut own = vec![Vec::new(); plans.len()];
        let mut named_by = vec![Vec::new(); plans.len()];
        for (id, plan) in plans.iter() {
            let Plan::Codec(program) = plan else {
                continue;
            };
            for node in &program.nodes {
                match &node.shape {
                    Shape::Id(t) if has_policy(t) => own[id.index()].push(*t),
                    Shape::Program(p) if p.index() < plans.len() => {
                        named_by[p.index()].push(id.index());
                    }
                    _ => {}
                }
            }
            own[id.index()].sort_unstable();
            own[id.index()].dedup();
        }
        let mut any: Vec<bool> = own.iter().map(|tables| !tables.is_empty()).collect();
        let mut new: Vec<usize> = (0..any.len()).filter(|n| any[*n]).collect();
        while let Some(n) = new.pop() {
            for from in &named_by[n] {
                if !any[*from] {
                    any[*from] = true;
                    new.push(*from);
                }
            }
        }
        ReadIds { own, any }
    }
}

impl Checker<'_> {
    fn ty(&self, t: Ty) -> Checked {
        self.type_id(t.id)
    }

    fn type_id(&self, t: TypeId) -> Checked {
        there("type", t.0, self.counts.types as usize)
    }

    fn function(&self, f: FuncId) -> Checked {
        there("function", f.0, self.counts.functions as usize)
    }

    fn functions(&self, all: &[FuncId]) -> Checked {
        all.iter().try_for_each(|f| self.function(*f))
    }

    fn constant(&self, k: ConstId) -> Checked {
        there("constant", k.0, self.counts.constants as usize)
    }

    fn a_let(&self, l: LetId) -> Checked {
        there("let", l.0, self.counts.lets as usize)
    }

    fn lets(&self, all: impl IntoIterator<Item = LetId>) -> Checked {
        all.into_iter().try_for_each(|l| self.a_let(l))
    }

    fn context(&self, c: ContextId) -> Checked {
        there("context", c.0, self.counts.contexts as usize)
    }

    fn pattern(&self, p: PatternId) -> Checked {
        there("pattern", p.0, self.counts.patterns as usize)
    }

    fn table(&self, t: TableId) -> Checked {
        there("table", t.0, self.plans.tables().len())
    }

    fn literal(&self, s: SqlId) -> Checked {
        there("literal", s.0, self.plans.literals().len())
    }

    /// Refuses a plan that is not there or is none of these kinds.
    fn plan(&self, p: PlanId, kinds: &[PlanKind], what: &'static str) -> Checked {
        there("plan", p.0, self.plans.len())?;
        // One that is reserved has an error of its own.
        let kind = self.plans.get(p).map(Plan::kind);
        rule(kind.is_none_or(|k| kinds.contains(&k)), what)
    }

    fn codec(&self, c: CodecId) -> Checked {
        let what = "a plan that is no codec where one is named";
        self.plan(c.into(), &[PlanKind::Codec], what)
    }

    fn codecs(&self, all: impl IntoIterator<Item = CodecId>) -> Checked {
        all.into_iter().try_for_each(|c| self.codec(c))
    }

    fn statement_id(&self, s: StatementId) -> Checked {
        let what = "a plan that is no statement where one is named";
        self.plan(s.into(), &[PlanKind::Statement], what)
    }

    fn result_id(&self, r: ResultId) -> Checked {
        let what = "a plan that is no result where one is named";
        self.plan(r.into(), &[PlanKind::Result], what)
    }

    fn job_id(&self, j: JobId) -> Checked {
        let what = "a plan that is no job where one is named";
        self.plan(j.into(), &[PlanKind::Job], what)
    }

    fn event_id(&self, e: EventId) -> Checked {
        let what = "a plan that is no event where one is named";
        self.plan(e.into(), &[PlanKind::Event], what)
    }

    fn default(&self, d: DefaultValue) -> Checked {
        match d {
            DefaultValue::Constant(k) => self.constant(k),
            DefaultValue::Computed(f) => self.function(f),
        }
    }

    fn setting<T>(&self, s: &Setting<T>) -> Checked {
        match s {
            Setting::Known(_) => Ok(()),
            Setting::Startup(l) => self.a_let(*l),
        }
    }

    /// A setting that is a name.
    fn named_setting(&self, s: &Setting<Box<str>>) -> Checked {
        match s {
            Setting::Known(name) => named(name),
            Setting::Startup(l) => self.a_let(*l),
        }
    }

    fn content(&self, c: Content) -> Checked {
        match c {
            Content::Json(c) => self.codec(c),
            Content::Html | Content::Text | Content::Bytes => Ok(()),
        }
    }

    fn signature(&self, s: &Signature) -> Checked {
        rule(
            s.results.len() <= MAX_RESULTS,
            "a signature with more than two results",
        )?;
        let mut types = s.params.iter().chain(&s.results);
        types.try_for_each(|t| self.ty(*t))
    }

    fn any(&self, plan: &Plan) -> Checked {
        place(plan.place())?;
        match plan {
            Plan::Codec(p) => self.codec_plan(p),
            Plan::Route(p) => self.route_plan(p),
            Plan::Socket(p) => self.socket_plan(p),
            Plan::Result(p) => self.result_plan(p),
            Plan::Statement(p) => self.statement_plan(p),
            Plan::Part(p) => self.part_plan(p),
            Plan::Markup(p) => self.markup_plan(p),
            Plan::Env(p) => self.env_plan(p),
            Plan::Client(p) => self.client_plan(p),
            Plan::Job(p) => self.job_plan(p),
            Plan::Handler(p) => self.handler_plan(p),
            Plan::Schedule(p) => self.schedule_plan(p),
            Plan::Event(p) => self.event_plan(p),
            Plan::Topic(p) => self.topic_plan(p),
            Plan::ErrorPage(p) => self.error_page_plan(p),
        }
    }
}

fn place(p: &Place) -> Checked {
    named(&p.file)
}

fn operand(n: u32, signature: &Signature) -> Checked {
    there("operand", n, signature.params.len())
}

fn operands(all: impl IntoIterator<Item = u32>, signature: &Signature) -> Checked {
    all.into_iter().try_for_each(|n| operand(n, signature))
}

/// The first of `count` things that lies on a circle or leads to one, where
/// `next` gives those that a thing leads to. Things that are not there lead
/// nowhere.
///
/// Whatever leads only to things that are done is done. What is left when
/// nothing more gets done leads to a circle.
fn first_in_circle<I: Iterator<Item = u32>>(
    count: usize,
    next: impl Fn(usize) -> I,
) -> Option<usize> {
    let mut leads_to = vec![0u32; count];
    let mut back = vec![Vec::new(); count];
    for (from, own) in leads_to.iter_mut().enumerate() {
        for to in next(from).filter(|to| (*to as usize) < count) {
            *own += 1;
            back[to as usize].push(from);
        }
    }
    let mut done: Vec<usize> = (0..count).filter(|n| leads_to[*n] == 0).collect();
    while let Some(n) = done.pop() {
        for from in &back[n] {
            leads_to[*from] -= 1;
            if leads_to[*from] == 0 {
                done.push(*from);
            }
        }
    }
    leads_to.iter().position(|n| *n > 0)
}

/// The name of a plan that shares it with no other of its kind, and the kind.
fn own_name(plan: &Plan) -> Option<(PlanKind, &str, Option<&str>)> {
    let (name, function): (&str, Option<&str>) = match plan {
        Plan::Job(p) => (&p.name, None),
        Plan::Handler(p) => (&p.name, None),
        Plan::Event(p) => (&p.name, None),
        Plan::Topic(p) => (&p.name, None),
        Plan::Client(p) => (&p.client, Some(&p.function)),
        _ => return None,
    };
    Some((plan.kind(), name, function))
}

/// The first plan that has the name of an earlier one of its kind, and what is
/// wrong with it. The kinds are gone through in the order of their numbers.
fn second_of_a_name(plans: &Plans) -> Option<(PlanId, &'static str)> {
    let names = plans.iter().filter_map(|(id, p)| Some((own_name(p)?, id)));
    let mut names: Vec<_> = names.collect();
    names.sort_unstable();
    let again = names.windows(2).filter(|two| two[0].0 == two[1].0);
    let (kind, id) = again.map(|two| (two[1].0.0, two[1].1)).min()?;
    let what = match kind {
        PlanKind::Client => "a client with two functions of one name",
        PlanKind::Job => "two jobs of one name",
        PlanKind::Handler => "two handlers of one name",
        PlanKind::Event => "two events of one name",
        _ => "two topics of one name",
    };
    Some((id, what))
}

impl Plans {
    /// Whether every plan, table and literal keeps the rules
    /// ([`crate::check`]), in an image that has `counts` of what they name.
    /// The error is about the first that does not.
    pub fn check(&self, counts: &Counts) -> Result<(), PlanError> {
        let on = |entry| move |problem| PlanError { entry, problem };
        if let Some(p) = self.undefined() {
            let what = Problem::Rule("a plan that is reserved and not defined");
            return Err(on(Entry::Plan(p))(what));
        }
        let checker = Checker {
            plans: self,
            counts,
            read_ids: ReadIds::of(self),
        };
        for (id, plan) in self.iter() {
            checker.any(plan).map_err(on(Entry::Plan(id)))?;
        }
        if let Some((id, what)) = second_of_a_name(self) {
            return Err(on(Entry::Plan(id))(Problem::Rule(what)));
        }
        let circle = first_in_circle(self.len(), |n| {
            let root = match self.get(PlanId(n as u32)) {
                Some(Plan::Codec(p)) => p.root(),
                _ => None,
            };
            let program = root.and_then(|r| match r.shape {
                Shape::Program(p) => Some(p.0),
                _ => None,
            });
            program.into_iter()
        });
        if let Some(n) = circle {
            let what = Problem::Rule("a codec program that is only itself");
            return Err(on(Entry::Plan(PlanId(n as u32)))(what));
        }
        for (n, table) in self.tables().iter().enumerate() {
            let before = n.checked_sub(1).map(|n| &self.tables()[n]);
            let checked = checker.table_entry(table, before);
            checked.map_err(on(Entry::Table(TableId(n as u32))))?;
        }
        let stored = (0u32..).zip(self.tables()).map(|(n, t)| (&*t.stored, n));
        let mut stored: Vec<(&str, u32)> = stored.collect();
        stored.sort_unstable();
        let again = stored.windows(2).filter(|two| two[0].0 == two[1].0);
        if let Some(n) = again.map(|two| two[1].1).min() {
            let what = Problem::Rule("two tables of one name in the database");
            return Err(on(Entry::Table(TableId(n)))(what));
        }
        for (n, literal) in self.literals().iter().enumerate() {
            let checked = checker.literal_entry(literal);
            checked.map_err(on(Entry::Literal(SqlId(n as u32))))?;
        }
        let circle = first_in_circle(self.literals().len(), |n| {
            let pieces = self.literals()[n].pieces.iter();
            pieces.filter_map(|p| match p {
                SqlPiece::Splice(s) => s.map(|s| s.0),
                SqlPiece::Text(_) | SqlPiece::Parameter(_) => None,
            })
        });
        match circle {
            Some(n) => {
                let what = Problem::Rule("an `sql` literal that is a part of itself");
                Err(on(Entry::Literal(SqlId(n as u32)))(what))
            }
            None => Ok(()),
        }
    }
}
