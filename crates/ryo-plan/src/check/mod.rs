//! The check of plans: whether everything that they name is there, and
//! whether each keeps the rules of its type.
//!
//! [`Plans::check`] is made when an image is written and when one is read.
//! After it, whoever executes a plan can look up what it names without
//! asking whether it is there, and can go over nodes, rows and literals
//! without a guard against a circle.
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
//! - *Codec programs.* There is a node. A node names earlier ones. No program
//!   consists of itself: from a root that is a [`Shape::Program`], and so on
//!   from root to root, one gets to a root that is none.
//! - *Routes and client functions.* A segment of a path names an input that
//!   comes from the path, a [`Segment::Rest`](crate::route::Segment::Rest)
//!   the one that is the rest of it, and each such input is named by a
//!   segment. In a route nothing follows the rest. A client function sends as many values
//!   as it has operands. Those that go into its path are named by segments
//!   too, of either sort. Only a socket route has a
//!   [`Source::Connection`](crate::route::Source::Connection).
//! - *Statements and parts.* There is a step. A piece names a parameter of its
//!   step or part. The operand of a condition is a `bool`. A row node names
//!   earlier ones, [`RowNode::Rows`](crate::statement::RowNode::Rows) a later
//!   step, and [`Value::Keys`](crate::statement::Value::Keys) an earlier one. A
//!   step after the first reads something, and so does the first if the answer
//!   is made of rows, unless it splices a select list in. A page or batches are
//!   what [`When::Past`](crate::statement::When::Past) and
//!   [`Clause::Past`](crate::statement::Clause::Past) need, a page is what
//!   [`Value::PageSize`](crate::statement::Value::PageSize) needs, and a
//!   position is that of a key that there is. The columns of the first step of
//!   an `sql` literal are the literal's. A codec program is for `jsonb`.
//! - *An order.* A page and batches have the keys of one, and a page has their
//!   names, for its cursor. If a select list is spliced in, the query that has
//!   it gives all of this, and the statement has no order, rows, refusals or
//!   further steps of its own.
//! - *Query values.* A part that goes on from no other has a select list, a
//!   table and a key, or it is an `Sql` and has a text and nothing else that a
//!   clause is made of. A select list reads something.
//! - *Markup.* A constant is not empty, and does not follow another.
//! - *The rest.* No two jobs have one name, and no two handlers. The default of
//!   an `env` is a constant. The sets of a [`Cron`](crate::work::Cron) hold
//!   what they may, and something.
//! - *Tables* stand in the order of their names, and no two have one. If the
//!   key is generated, its column is the first, and is a `uuid`. A `require`
//!   has a number from 1.
//! - *Literals.* A scalar has one column. No literal is spliced into itself,
//!   through others or directly.
//!
//! What a rule would need the types of the image for is not looked at: whether
//! a function takes what it is given, whether a node fits its type, or whether
//! an operand that is spliced is a query. The verifier of lowering has the
//! types.
//!
//! [`Plans::check`]: crate::Plans::check
//! [`Use::plan`]: crate::route::Use::plan
//! [`MAX_RESULTS`]: crate::common::MAX_RESULTS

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

/// What the rules of one entry compare it with.
struct Checker<'a> {
    plans: &'a Plans,
    counts: &'a Counts,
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
        };
        for (id, plan) in self.iter() {
            checker.any(plan).map_err(on(Entry::Plan(id)))?;
        }
        if let Some(id) = self.repeated_name() {
            let what = match self.get(id) {
                Some(Plan::Job(_)) => "two jobs of one name",
                _ => "two handlers of one name",
            };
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
