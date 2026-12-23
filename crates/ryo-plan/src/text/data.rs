//! The text form of statements, parts, tables and `sql` literals.

use core::fmt::{self, Display, Formatter};

use super::{Lines, SqlText, by, flags, operand, quoted};
use crate::literal::{SqlLiteral, SqlPiece, SqlTerminal, SqlType};
use crate::statement::{
    Access, Answer, Clause, ColumnType, Fragment, Order, Parameter, PartPlan, Piece, RowError,
    RowNode, StatementPlan, Step, Stored, Value, When,
};
use crate::table::{Column, ObjectKind, OnDelete, StoredDefault, Table, TableKey};

/// As the reference engine writes it (§17.8(2)), but the `numeric` of a
/// `decimal` without a scale stands alone.
impl Display for ColumnType {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ColumnType::Boolean => "boolean",
            ColumnType::Bigint => "bigint",
            ColumnType::Numeric { scale: None } => "numeric",
            ColumnType::Numeric { scale: Some(n) } => {
                return write!(f, "numeric({}, {n})", 21 + u32::from(*n));
            }
            ColumnType::DoublePrecision => "double precision",
            ColumnType::Text => "text",
            ColumnType::Bytea => "bytea",
            ColumnType::Timestamptz => "timestamptz",
            ColumnType::Date => "date",
            ColumnType::Uuid => "uuid",
            ColumnType::Jsonb => "jsonb",
        })
    }
}

impl Display for Stored {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.column, if self.array { "[]" } else { "" })?;
        self.json.map_or(Ok(()), |c| write!(f, " by {c}"))
    }
}

impl Display for Clause {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Clause::Select => "select",
            Clause::From => "from",
            Clause::Where => "where",
            Clause::Past => "past",
            Clause::Order => "order",
            Clause::Limit => "limit",
            Clause::Offset => "offset",
            Clause::Needs => "needs",
            Clause::Unlimited => "unlimited",
        })
    }
}

impl Display for SqlType {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let array = if self.array { "[]" } else { "" };
        let null = if self.nullable { "?" } else { "" };
        write!(f, "{}{array}{null}", self.column)
    }
}

/// The text of pieces, in quotes.
fn sql(pieces: &[Piece]) -> impl Display + '_ {
    by(move |f| {
        let mut out = SqlText::default();
        for p in pieces {
            match p {
                Piece::Sql(s) => out.constant(s),
                Piece::Parameter(n) => out.parameter(*n)?,
                Piece::Alias(n) => out.hole(format_args!("a{n}"))?,
                Piece::Splice { operand: n, clause } => {
                    out.hole(format_args!("{} {clause}", operand(*n)))?;
                }
            }
        }
        write!(f, "{}", quoted(&out.text))
    })
}

fn order(o: &Order) -> impl Display + '_ {
    by(move |f| {
        write!(f, "ordered by {}", quoted(&o.text))?;
        let mut keys = o.keys.iter();
        keys.try_for_each(|(c, stored)| write!(f, ", c{c} {stored}"))
    })
}

impl Lines<'_, '_> {
    fn fragments(&mut self, all: &[Fragment]) -> fmt::Result {
        all.iter().try_for_each(|x| {
            let when = by(|f| match x.when {
                When::Always => f.write_str("always"),
                When::If { operand: n, is } => write!(f, "if {} is {is}", operand(n)),
                When::Past => f.write_str("if past"),
                When::Enforced => f.write_str("if enforced"),
            });
            self.line(format_args!("{when}: {}", sql(&x.pieces)))
        })
    }

    fn parameters(&mut self, all: &[Parameter]) -> fmt::Result {
        all.iter().enumerate().try_for_each(|(n, p)| {
            let value = by(|f| match p.value {
                Value::Operand(n) => write!(f, "{}", operand(n)),
                Value::Field { operand: n, field } => write!(f, "{}.{field} of each", operand(n)),
                Value::Keys { step, column } => write!(f, "c{column} of step {step}"),
                Value::Position(n) => write!(f, "position of key {n}"),
                Value::PageSize => f.write_str("size of the page and one"),
                Value::Computed(c) => write!(f, "computed by {c}"),
                Value::Limit(n) => write!(f, "limit {}", operand(n)),
                Value::Offset(n) => write!(f, "offset {}", operand(n)),
            });
            let field = by(|f| match &p.field {
                Some(name) => write!(f, ", field {}", quoted(name)),
                None => Ok(()),
            });
            self.line(format_args!("${} = {value} as {}{field}", n + 1, p.stored))
        })
    }

    fn step(&mut self, s: &Step) -> fmt::Result {
        self.fragments(&s.fragments)?;
        self.parameters(&s.parameters)?;
        for (n, row) in s.rows.iter().enumerate() {
            let what = by(|f| match row {
                RowNode::Column { column, ty, stored } => write!(f, "{ty}: c{column} {stored}"),
                RowNode::Record {
                    ty,
                    fields,
                    present,
                } => {
                    write!(f, "{ty}: record")?;
                    present.map_or(Ok(()), |c| write!(f, " if c{c}"))?;
                    let mut fields = fields.iter();
                    fields.try_for_each(|(field, node)| write!(f, ", .{field} = n{node}"))
                }
                RowNode::Rows {
                    ty,
                    step,
                    parent,
                    child,
                } => write!(f, "{ty}: rows of step {step} where c{child} is c{parent}"),
            });
            self.line(format_args!("n{n} {what}"))?;
        }
        s.refusals.iter().try_for_each(|r| {
            let error = by(|f| match &r.error {
                RowError::Forbidden => f.write_str("forbidden"),
                RowError::NotFound(t) => write!(f, "not found {t}"),
                RowError::Conflict(field) => write!(f, "conflict {}", quoted(field)),
            });
            self.line(format_args!("require c{} else {error}", r.column))
        })
    }

    fn steps(&mut self, name: &str, all: &[Step]) -> fmt::Result {
        all.iter().enumerate().try_for_each(|(n, s)| {
            self.line(format_args!("{name} {n}"))?;
            self.below(|out| out.step(s))
        })
    }

    fn accesses(&mut self, tables: &[Access], indexes: &[Box<str>]) -> fmt::Result {
        let tables = tables.iter().map(|a| {
            let changed = if a.write { " changed" } else { "" };
            by(move |f| write!(f, "{}{changed}", a.table))
        });
        self.list("tables", tables)?;
        self.list("indexes", indexes.iter().map(|i| quoted(i)))
    }

    pub(super) fn statement_plan(&mut self, p: &StatementPlan) -> fmt::Result {
        self.line(&p.signature)?;
        self.maybe("literal", p.literal)?;
        self.maybe("on", p.on.map(operand))?;
        self.steps("step", &p.steps)?;
        match &p.answer {
            Answer::Rows => self.line("answer rows")?,
            Answer::First => self.line("answer first or null")?,
            Answer::One(None) => self.line("answer one")?,
            Answer::One(Some(t)) => self.line(format_args!("answer one, or not found {t}"))?,
            Answer::Value => self.line("answer value")?,
            Answer::Affected => self.line("answer how many")?,
            Answer::Done => self.line("answer nothing")?,
            Answer::Page {
                after,
                size,
                order: o,
            } => {
                let (after, size, o) = (operand(*after), operand(*size), order(o));
                self.line(format_args!("answer page after {after} of {size}, {o}"))?;
            }
            Answer::Batches { size, order: o } => {
                let (size, o) = (operand(*size), order(o));
                self.line(format_args!("answer batches of {size}, {o}"))?;
            }
        }
        match p.bound() {
            Some(n) if matches!(p.answer, Answer::Batches { .. }) => {
                self.line(format_args!("statements {n} for each batch"))?;
            }
            Some(n) => self.line(format_args!("statements {n}"))?,
            None => self.line("statements unknown")?,
        }
        self.accesses(&p.tables, &p.indexes)
    }

    pub(super) fn part_plan(&mut self, p: &PartPlan) -> fmt::Result {
        self.line(&p.signature)?;
        self.maybe("base", p.base.map(operand))?;
        self.steps("select", &p.select)?;
        for (name, all) in [
            ("from", &p.from),
            ("filter", &p.filter),
            ("needs", &p.needs),
        ] {
            if !all.is_empty() {
                self.line(name)?;
                self.below(|out| out.fragments(all))?;
            }
        }
        for (n, k) in p.keys.iter().enumerate() {
            self.line(format_args!("key {n} {} {}", quoted(&k.name), k.stored))?;
            self.below(|out| {
                out.line(format_args!("value {}", sql(&k.value)))?;
                out.line(format_args!("order {}", sql(&k.order)))?;
                out.line(format_args!("past {}", sql(&k.past)))?;
                out.line(format_args!("same {}", sql(&k.same)))
            })?;
        }
        self.parameters(&p.parameters)?;
        self.maybe("limit", p.limit.map(operand))?;
        self.maybe("offset", p.offset.map(operand))?;
        self.accesses(&p.tables, &p.indexes)
    }

    fn column(&mut self, n: usize, c: &Column) -> fmt::Result {
        let null = if c.nullable { "null" } else { "not null" };
        let default = by(|f| match &c.default {
            None => Ok(()),
            Some(StoredDefault::Constant(text)) => write!(f, ", default {}", quoted(text)),
            Some(StoredDefault::Computed) => f.write_str(", default computed"),
        });
        let references = by(|f| c.references.map_or(Ok(()), |t| write!(f, ", of {t}")));
        let (name, stored) = (quoted(&c.name), quoted(&c.stored));
        self.line(format_args!(
            "c{n} {name} as {stored} {} {null}{default}{references}",
            c.column
        ))?;
        self.below(|out| {
            out.line(format_args!("type {}", quoted(&c.shape)))?;
            out.list("cases", c.cases.iter().map(|x| quoted(x)))?;
            out.list("matches", c.patterns.iter().map(|x| quoted(x)))
        })
    }

    pub(super) fn table(&mut self, head: impl Display, t: &Table) -> fmt::Result {
        self.line(format_args!("{head}table {}", t.place))?;
        self.below(|out| {
            out.line(format_args!(
                "name {} as {}",
                quoted(&t.name),
                quoted(&t.stored)
            ))?;
            match t.key {
                TableKey::Generated => out.line("key generated")?,
                TableKey::Declared(c) => out.line(format_args!("key c{c}"))?,
            }
            let columns = t.columns.iter().enumerate();
            columns
                .into_iter()
                .try_for_each(|(n, c)| out.column(n, c))?;
            for o in &t.objects {
                out.object(o)?;
            }
            let p = t.policies;
            out.list(
                "policies",
                flags(&[(p.read, "read"), (p.write, "write"), (p.create, "create")]),
            )
        })
    }

    fn object(&mut self, o: &crate::table::Object) -> fmt::Result {
        let what = by(|f| match &o.kind {
            ObjectKind::PrimaryKey => f.write_str("primary key"),
            ObjectKind::Unique => f.write_str("unique"),
            ObjectKind::Foreign { table, delete } => {
                let delete = match delete {
                    OnDelete::Cascade => "cascade",
                    OnDelete::SetNull => "set null",
                    OnDelete::Restrict => "restrict",
                };
                write!(f, "foreign {table}, {delete}")
            }
            ObjectKind::Index { automatic: true } => f.write_str("index, automatic"),
            ObjectKind::Index { automatic: false } => f.write_str("index"),
            ObjectKind::Cases => f.write_str("cases"),
            ObjectKind::Refined(limits) => {
                f.write_str("refined")?;
                let mut all = limits.iter().enumerate();
                all.try_for_each(|(i, l)| write!(f, "{} {l}", if i == 0 { "" } else { "," }))
            }
            ObjectKind::Require {
                number,
                message,
                condition,
            } => {
                write!(f, "require {number} else {}", quoted(message))?;
                match condition {
                    Some(sql) => write!(f, ", in sql {}", quoted(sql)),
                    None => f.write_str(", not in sql yet"),
                }
            }
        });
        let columns = by(|f| {
            let mut all = o.columns.iter().enumerate();
            all.try_for_each(|(i, c)| write!(f, "{}c{c}", if i == 0 { "" } else { ", " }))
        });
        self.line(format_args!(
            "object {} ({columns}): {what}",
            quoted(&o.name)
        ))
    }

    pub(super) fn literal(&mut self, head: impl Display, l: &SqlLiteral) -> fmt::Result {
        self.line(format_args!("{head}literal {}", l.place))?;
        self.below(|out| {
            let mut sql = SqlText::default();
            for p in &l.pieces {
                match p {
                    SqlPiece::Text(s) => sql.constant(s),
                    SqlPiece::Parameter(n) => sql.parameter(*n)?,
                    SqlPiece::Splice(Some(s)) => sql.hole(s)?,
                    SqlPiece::Splice(None) => sql.hole('?')?,
                }
            }
            out.line(quoted(&sql.text))?;
            for (n, t) in l.parameters.iter().enumerate() {
                out.line(format_args!("${} = {t}", n + 1))?;
            }
            out.line(match l.terminal {
                SqlTerminal::All => "all",
                SqlTerminal::First => "first",
                SqlTerminal::One => "one",
                SqlTerminal::Scalar => "scalar",
                SqlTerminal::Run => "run",
                SqlTerminal::Fragment => "fragment",
            })?;
            for c in &l.columns {
                let missing = if c.required { "" } else { ", optional" };
                out.line(format_args!("column {} {}{missing}", quoted(&c.name), c.ty))?;
            }
            out.list("is", flags(&[(l.sudo, "in sudo")]))?;
            out.maybe("on", l.database.as_ref().map(|d| quoted(d)))
        })
    }
}

impl Display for Table {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        Lines { f, depth: 0 }.table("", self)
    }
}

impl Display for SqlLiteral {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        Lines { f, depth: 0 }.literal("", self)
    }
}
