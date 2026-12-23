//! The text form of plans, for golden files and for whoever looks at one.
//!
//! A plan, a [`Table`], an [`SqlLiteral`] and [`Plans`] print themselves with
//! `Display`. There is one item in a line, and what belongs to it is indented
//! below it. A plan begins with its kind and its place, and among [`Plans`]
//! with its id before that. Nothing depends on the order of a hash table or on
//! an address: equal plans print the same text.
//!
//! The text is made to be read and compared, not to be read back. It shows every
//! field of a value, and two plans that keep the rules and differ print two
//! texts.
//!
//! # How to read it
//!
//! - Ids have their letters: `t4` a type, `f3` a function, `k0` a constant,
//!   `let2` a `let`, `ctx1` a context, `re0` a pattern, `p7` a plan, `tb1` a
//!   table, `sql0` a literal. A type with `?` can be null.
//! - `%2` is operand 2. `n3` is a node of a codec program or a row node, and
//!   `.1` the field with the index 1.
//! - Lines and columns count from 1, as an editor does.
//! - A route and a socket route begin with a list of their stages, each with
//!   its number in §12.5, and what a stage takes stands beside it.
//! - A statement shows its text fragment by fragment, with the condition for
//!   which each is sent. In the text, `$1` is the first parameter in the list
//!   below it, `{a0}` alias 0, and `{%0 where}` the clause `where` of the
//!   query that is operand 0. The numbers that are sent to the database are
//!   given after folding, and can be others. In an `sql` literal, `{sql0}` is
//!   another literal and `{?}` an `Sql` that is known when the program runs.
//! - A `$` or a `{` of the text itself stands there twice. `{|}` is where two
//!   pieces meet that would read as one, and `{}` is a piece without text.
//! - Texts are in quotes, and escaped as Rust does it. The files of places and
//!   the segments of paths are escaped without quotes, in a segment also a
//!   blank, a slash and a brace.
//!
//! ## Alternatives rejected
//!
//! - **`Debug`**: the same content in five times the lines, most of which are
//!   names of fields and brackets.
//! - **A form that is read back**, as LIR has: plans are written by hand in
//!   Rust, and a parser would be a second statement of every type.
//!
//! [`Plans`]: crate::Plans
//! [`Table`]: crate::table::Table
//! [`SqlLiteral`]: crate::literal::SqlLiteral

use core::fmt::{self, Display, Formatter, Write};

use crate::check::Entry;
use crate::common::{Content, DefaultValue, Isolation, Place, Setting, Signature, Ty, Verb};
use crate::plans::{Plan, Plans};

mod codec;
mod data;
mod web;
mod work;

/// Lines, each at its depth.
struct Lines<'a, 'b> {
    f: &'a mut Formatter<'b>,
    depth: usize,
}

impl Lines<'_, '_> {
    /// Writes a line.
    fn line(&mut self, line: impl Display) -> fmt::Result {
        for _ in 0..self.depth {
            self.f.write_str("  ")?;
        }
        writeln!(self.f, "{line}")
    }

    /// Writes what belongs to the line before.
    fn below(&mut self, write: impl FnOnce(&mut Self) -> fmt::Result) -> fmt::Result {
        self.depth += 1;
        write(self)?;
        self.depth -= 1;
        Ok(())
    }

    /// Writes a line if there is something for it.
    fn maybe(&mut self, name: &str, what: Option<impl Display>) -> fmt::Result {
        match what {
            Some(w) => self.line(format_args!("{name} {w}")),
            None => Ok(()),
        }
    }

    /// Writes a line with a list, if it is not empty.
    fn list<T: Display>(&mut self, name: &str, all: impl IntoIterator<Item = T>) -> fmt::Result {
        let mut all = all.into_iter().peekable();
        if all.peek().is_none() {
            return Ok(());
        }
        let mut line = String::from(name);
        for (i, x) in all.enumerate() {
            write!(line, "{} {x}", if i == 0 { "" } else { "," })?;
        }
        self.line(line)
    }
}

/// What prints by calling a function.
struct By<F>(F);

impl<F: Fn(&mut Formatter<'_>) -> fmt::Result> Display for By<F> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        (self.0)(f)
    }
}

/// [`By`] a closure, whose argument then needs no type.
fn by(f: impl Fn(&mut Formatter<'_>) -> fmt::Result) -> impl Display {
    By(f)
}

/// A text in quotes.
fn quoted(s: &str) -> impl Display + '_ {
    by(move |f| write!(f, "{s:?}"))
}

/// A segment of a path, or of the path of a group.
fn segment(s: &str) -> impl Display + '_ {
    by(move |f| {
        s.chars().try_for_each(|c| match c {
            ' ' | '/' | '{' => write!(f, "{}", c.escape_unicode()),
            _ => write!(f, "{}", c.escape_debug()),
        })
    })
}

/// A text for the database, piece by piece. Constant text is told from what
/// stands in braces or after a `$`.
#[derive(Default)]
struct SqlText {
    text: String,
    /// What the last piece was.
    last: LastPiece,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum LastPiece {
    /// Something that ends by itself, or nothing.
    #[default]
    Closed,
    /// A text.
    Text,
    /// A parameter, which more digits would make another one.
    Parameter,
}

impl SqlText {
    fn constant(&mut self, s: &str) {
        let Some(first) = s.chars().next() else {
            self.text.push_str("{}");
            self.last = LastPiece::Closed;
            return;
        };
        let runs_on = match self.last {
            LastPiece::Closed => false,
            LastPiece::Text => true,
            LastPiece::Parameter => first.is_ascii_digit(),
        };
        self.text.push_str(if runs_on { "{|}" } else { "" });
        for c in s.chars() {
            if matches!(c, '$' | '{') {
                self.text.push(c);
            }
            self.text.push(c);
        }
        self.last = LastPiece::Text;
    }

    fn parameter(&mut self, n: u32) -> fmt::Result {
        self.last = LastPiece::Parameter;
        write!(self.text, "${}", u64::from(n) + 1)
    }

    fn hole(&mut self, what: impl Display) -> fmt::Result {
        self.last = LastPiece::Closed;
        write!(self.text, "{{{what}}}")
    }
}

/// The name of an operand.
fn operand(n: u32) -> impl Display {
    by(move |f| write!(f, "%{n}"))
}

fn micros(n: i64) -> impl Display {
    by(move |f| write!(f, "{n}us"))
}

/// A setting whose value prints as `show` says.
fn setting<'s, T, D: Display>(
    s: &'s Setting<T>,
    show: impl Fn(&'s T) -> D + 's,
) -> impl Display + 's {
    by(move |f| match s {
        Setting::Known(v) => write!(f, "{}", show(v)),
        Setting::Startup(l) => write!(f, "{l}"),
    })
}

/// The words of `flags` whose condition holds.
fn flags<'s>(flags: &'s [(bool, &'s str)]) -> impl Iterator<Item = &'s str> {
    flags.iter().filter(|(set, _)| *set).map(|(_, name)| *name)
}

impl Display for Ty {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.id, if self.nullable { "?" } else { "" })
    }
}

/// `(t1, t4?) -> (t9), waits`.
impl Display for Signature {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let list = |f: &mut Formatter<'_>, types: &[Ty]| {
            f.write_char('(')?;
            for (i, t) in types.iter().enumerate() {
                write!(f, "{}{t}", if i == 0 { "" } else { ", " })?;
            }
            f.write_char(')')
        };
        list(f, &self.params)?;
        f.write_str(" -> ")?;
        list(f, &self.results)?;
        f.write_str(if self.waits { ", waits" } else { "" })
    }
}

/// The file, escaped, and the line and the column, both from 1.
impl Display for Place {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let (line, column) = (u64::from(self.at.line), u64::from(self.at.column));
        let file = self.file.escape_debug();
        write!(f, "{file}:{}:{}", line + 1, column + 1)
    }
}

impl Display for DefaultValue {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            DefaultValue::Constant(k) => write!(f, "{k}"),
            DefaultValue::Computed(c) => write!(f, "{c}"),
        }
    }
}

impl Display for Content {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Content::Json(c) => write!(f, "json {c}"),
            Content::Html => f.write_str("html"),
            Content::Text => f.write_str("text"),
            Content::Bytes => f.write_str("bytes"),
        }
    }
}

impl Display for Verb {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Verb::Get => "get",
            Verb::Post => "post",
            Verb::Put => "put",
            Verb::Patch => "patch",
            Verb::Delete => "delete",
        })
    }
}

impl Display for Isolation {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Isolation::Serializable => "serializable",
            Isolation::RepeatableRead => "repeatable_read",
            Isolation::ReadCommitted => "read_committed",
        })
    }
}

impl Lines<'_, '_> {
    /// A plan, with `head` before its kind.
    fn plan(&mut self, head: impl Display, plan: &Plan) -> fmt::Result {
        self.line(format_args!("{head}{} {}", plan.kind(), plan.place()))?;
        self.below(|out| match plan {
            Plan::Codec(p) => out.codec_plan(p),
            Plan::Route(p) => out.route_plan(p),
            Plan::Socket(p) => out.socket_plan(p),
            Plan::Result(p) => out.result_plan(p),
            Plan::Statement(p) => out.statement_plan(p),
            Plan::Part(p) => out.part_plan(p),
            Plan::Markup(p) => out.markup_plan(p),
            Plan::Env(p) => out.env_plan(p),
            Plan::Client(p) => out.client_plan(p),
            Plan::Job(p) => out.job_plan(p),
            Plan::Handler(p) => out.handler_plan(p),
            Plan::Schedule(p) => out.schedule_plan(p),
            Plan::Event(p) => out.event_plan(p),
            Plan::Topic(p) => out.topic_plan(p),
            Plan::ErrorPage(p) => out.error_page_plan(p),
        })
    }
}

impl Display for Plan {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        Lines { f, depth: 0 }.plan("", self)
    }
}

macro_rules! print_plans {
    ($($kind:ident $plan:ident $method:ident;)*) => {$(
        impl Display for $plan {
            fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
                let mut out = Lines { f, depth: 0 };
                out.line(format_args!("{} {}", crate::PlanKind::$kind, self.place))?;
                out.below(|out| out.$method(self))
            }
        }
    )*};
}

use crate::client::{ClientPlan, EnvPlan};
use crate::codec::CodecPlan;
use crate::markup::MarkupPlan;
use crate::route::{ErrorPagePlan, ResultPlan, RoutePlan, SocketPlan};
use crate::statement::{PartPlan, StatementPlan};
use crate::work::{EventPlan, HandlerPlan, JobPlan, SchedulePlan, TopicPlan};

print_plans! {
    Codec CodecPlan codec_plan;
    Route RoutePlan route_plan;
    Socket SocketPlan socket_plan;
    Result ResultPlan result_plan;
    Statement StatementPlan statement_plan;
    Part PartPlan part_plan;
    Markup MarkupPlan markup_plan;
    Env EnvPlan env_plan;
    Client ClientPlan client_plan;
    Job JobPlan job_plan;
    Handler HandlerPlan handler_plan;
    Schedule SchedulePlan schedule_plan;
    Event EventPlan event_plan;
    Topic TopicPlan topic_plan;
    ErrorPage ErrorPagePlan error_page_plan;
}

impl Plans {
    /// One entry with its id, as [`Plans`] prints it. If there is no such
    /// entry, nothing is printed; a plan that is only reserved says so.
    pub fn entry(&self, entry: Entry) -> impl Display + '_ {
        by(move |f| {
            let mut out = Lines { f, depth: 0 };
            match entry {
                Entry::Plan(id) => match self.get(id) {
                    Some(p) => out.plan(format_args!("{id} "), p),
                    None if id.index() < self.len() => out.line(format_args!("{id} reserved")),
                    None => Ok(()),
                },
                Entry::Table(id) => match self.table(id) {
                    Some(t) => out.table(format_args!("{id} "), t),
                    None => Ok(()),
                },
                Entry::Literal(id) => match self.literal(id) {
                    Some(l) => out.literal(format_args!("{id} "), l),
                    None => Ok(()),
                },
            }
        })
    }

    /// Every entry: the plans, reserved ones too, then the tables and the
    /// literals, each in its order.
    pub fn entries(&self) -> impl Iterator<Item = Entry> + use<> {
        let plans = (0..self.len() as u32).map(|n| Entry::Plan(crate::id::PlanId(n)));
        let tables = (0..self.tables().len() as u32).map(|n| Entry::Table(crate::id::TableId(n)));
        let literals = 0..self.literals().len() as u32;
        plans
            .chain(tables)
            .chain(literals.map(|n| Entry::Literal(crate::id::SqlId(n))))
    }
}

impl Display for Plans {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        for e in self.entries() {
            self.entry(e).fmt(f)?;
        }
        Ok(())
    }
}
