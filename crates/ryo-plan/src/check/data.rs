//! The rules of statements, parts, tables and `sql` literals.

use super::{
    Checked, Checker, Problem, all_named, distinct, named, operand, place, rule, scale, there,
};
use crate::codec::Limit;
use crate::common::{Signature, Ty};
use crate::id::TypeId;
use crate::literal::{SqlColumn, SqlLiteral, SqlPiece, SqlTerminal};
use crate::statement::{
    Access, Answer, Clause, ColumnType, Fragment, Order, Parameter, PartPlan, Piece, RowError,
    RowNode, StatementPlan, Step, Stored, Value, When,
};
use crate::table::{Column, Object, ObjectKind, OnDelete, Table, TableKey};

/// What the steps of a statement, or the select of a part, may name.
struct Scope<'a> {
    signature: &'a Signature,
    /// How many keys the order has.
    keys: usize,
    /// Whether there are fragments for a later page or batch.
    has_past: bool,
    /// Whether the answer is a page.
    is_page: bool,
    /// How many columns the first step has, if that is known.
    columns: Option<usize>,
    /// What can be spliced in.
    splices: Splices,
}

/// The clauses that a text can take from a query value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Splices {
    /// None.
    None,
    /// The text of an `Sql`.
    Text,
    /// All.
    All,
}

impl Checker<'_> {
    fn stored(&self, s: &Stored) -> Checked {
        self.codecs(s.json)?;
        rule(
            s.json.is_none() || s.column == ColumnType::Jsonb,
            "a codec for a column that is no `jsonb`",
        )?;
        rule(
            s.json.is_some() || s.column != ColumnType::Jsonb,
            "a `jsonb` without a codec",
        )?;
        digits(s.column)
    }

    fn accesses(&self, all: &[Access]) -> Checked {
        all.iter().try_for_each(|a| self.table(a.table))
    }

    /// `is_past` says whether these are sent only if there is a position to go
    /// on from.
    fn pieces(
        &self,
        all: &[Piece],
        is_past: bool,
        parameters: &[Parameter],
        scope: &Scope<'_>,
    ) -> Checked {
        let position = "a position to go on from where there may be none";
        all.iter().try_for_each(|p| match p {
            Piece::Sql(_) | Piece::Alias(_) => Ok(()),
            Piece::Parameter(n) => {
                there("parameter", *n, parameters.len())?;
                let value = parameters[*n as usize].value;
                rule(is_past || !matches!(value, Value::Position(_)), position)
            }
            Piece::Splice { operand: n, clause } => {
                operand(*n, scope.signature)?;
                rule(
                    scope.splices != Splices::None,
                    "a query that is spliced into a part of another",
                )?;
                rule(
                    scope.splices == Splices::All || *clause == Clause::From,
                    "a clause of a query in the text of an `sql`",
                )?;
                rule(is_past || *clause != Clause::Past, position)
            }
        })
    }

    fn fragments(&self, all: &[Fragment], parameters: &[Parameter], scope: &Scope<'_>) -> Checked {
        all.iter().try_for_each(|f| {
            match f.when {
                When::Always | When::Enforced => {}
                When::If { operand: n, is: _ } => {
                    operand(n, scope.signature)?;
                    rule(
                        scope.signature.params[n as usize] == Ty::of(TypeId::BOOL),
                        "a condition on an operand that is no `bool`",
                    )?;
                }
                When::Past => rule(
                    scope.has_past,
                    "a fragment for a later page of what has no pages",
                )?,
            }
            self.pieces(&f.pieces, f.when == When::Past, parameters, scope)
        })
    }

    /// Checks parameter by parameter. `own` is the number of the step, and
    /// `steps` how many there are.
    fn parameters(
        &self,
        all: &[Parameter],
        own: usize,
        steps: usize,
        scope: &Scope<'_>,
    ) -> Checked {
        all.iter().try_for_each(|p| {
            self.stored(&p.stored)?;
            p.field.as_ref().map_or(Ok(()), |f| named(f))?;
            rule(
                p.stored.array || !matches!(p.value, Value::Field { .. } | Value::Keys { .. }),
                "a value of each row that is not sent as an array",
            )?;
            match p.value {
                Value::Operand(n)
                | Value::Field {
                    operand: n,
                    field: _,
                } => operand(n, scope.signature),
                Value::Limit(n) | Value::Offset(n) => count_of_rows(n, scope.signature),
                Value::Keys { step, column } => {
                    there("step", step, steps)?;
                    rule(
                        (step as usize) < own,
                        "keys of a step that is not an earlier one",
                    )?;
                    column_of(step as usize, column, scope)
                }
                Value::Position(n) => there("order key", n, scope.keys),
                Value::PageSize => rule(scope.is_page, "the size of a page in what has no pages"),
                Value::Computed(f) => self.function(f),
            }
        })
    }

    fn steps(&self, all: &[Step], scope: &Scope<'_>) -> Checked {
        for (own, step) in all.iter().enumerate() {
            self.fragments(&step.fragments, &step.parameters, scope)?;
            self.parameters(&step.parameters, own, all.len(), scope)?;
            self.rows(&step.rows, own, all.len(), scope)?;
            step.refusals.iter().try_for_each(|r| {
                column_of(own, r.column, scope)?;
                match &r.error {
                    RowError::Forbidden => Ok(()),
                    RowError::NotFound(t) => self.table(*t),
                    RowError::Conflict(field) => named(field),
                }
            })?;
            rule(
                own == 0 || !step.rows.is_empty(),
                "a further step that reads nothing",
            )?;
        }
        Ok(())
    }

    fn rows(&self, all: &[RowNode], own: usize, steps: usize, scope: &Scope<'_>) -> Checked {
        for (n, row) in all.iter().enumerate() {
            match row {
                RowNode::Column { column, ty, stored } => {
                    column_of(own, *column, scope)?;
                    self.ty(*ty)?;
                    self.stored(stored)?;
                }
                RowNode::Record {
                    ty,
                    fields,
                    present,
                } => {
                    self.ty(*ty)?;
                    fields.iter().try_for_each(|(_, node)| {
                        there("row node", *node, all.len())?;
                        rule(
                            (*node as usize) < n,
                            "a row node that names itself or a later one",
                        )
                    })?;
                    present.map_or(Ok(()), |c| column_of(own, c, scope))?;
                }
                RowNode::Rows {
                    ty,
                    step,
                    parent,
                    child,
                } => {
                    self.ty(*ty)?;
                    there("step", *step, steps)?;
                    rule(
                        *step as usize > own,
                        "rows of a step that is not a later one",
                    )?;
                    column_of(own, *parent, scope)?;
                    column_of(*step as usize, *child, scope)?;
                }
            }
        }
        Ok(())
    }

    /// Checks the order of a page or of batches. It is that of the query if
    /// one is taken over, and the statement's own otherwise.
    fn order(&self, o: &Order, takes_over: bool, scope: &Scope<'_>) -> Checked {
        if takes_over {
            return rule(
                *o == Order::default(),
                "an order beside that of the query that is taken over",
            );
        }
        rule(!o.keys.is_empty(), "a page or batches without an order")?;
        // No cursor of a batch is signed.
        rule(
            !scope.is_page || !o.text.is_empty(),
            "a page without the names of its order",
        )?;
        o.keys.iter().try_for_each(|(column, stored)| {
            column_of(0, *column, scope)?;
            self.stored(stored)
        })
    }

    pub(super) fn statement_plan(&self, p: &StatementPlan) -> Checked {
        self.signature(&p.signature)?;
        if let Some(s) = p.literal {
            self.literal(s)?;
        }
        let literal = p.literal.and_then(|s| self.plans.literal(s));
        let (keys, has_past, is_page) = match &p.answer {
            Answer::Page { order, .. } => (order.keys.len(), true, true),
            Answer::Batches { order, .. } => (order.keys.len(), true, false),
            Answer::Rows
            | Answer::First
            | Answer::One(_)
            | Answer::Value
            | Answer::Affected
            | Answer::Done => (0, false, false),
        };
        let scope = Scope {
            signature: &p.signature,
            keys,
            has_past,
            is_page,
            columns: literal.map(|l| l.columns.len()),
            splices: match literal {
                Some(_) => Splices::Text,
                None => Splices::All,
            },
        };
        let first = p.steps.first();
        let first = first.ok_or(Problem::Rule("a statement without a step"))?;
        self.steps(&p.steps, &scope)?;
        let selects = splices(p).filter(|(_, _, c)| *c == Clause::Select);
        let takes_over = selects.clone().next().is_some();
        rule(
            !takes_over
                || (p.steps.len() == 1 && first.rows.is_empty() && first.refusals.is_empty()),
            "rows, refusals or steps beside those of the query that is taken over",
        )?;
        rule(
            !takes_over
                || (selects.clone().count() == 1 && selects.clone().all(|s| s.0 == When::Always)),
            "a select list that is not spliced in once and always",
        )?;
        let mut queries = splices(p).map(|(_, operand, _)| operand);
        let query = queries.next();
        rule(
            literal.is_some() || queries.all(|q| Some(q) == query),
            "clauses of two queries",
        )?;
        let makes_rows = match &p.answer {
            Answer::Rows | Answer::First | Answer::Value => true,
            Answer::One(table) => {
                table.map_or(Ok(()), |t| self.table(t))?;
                true
            }
            Answer::Page { after, size, order } => {
                operand(*after, &p.signature)?;
                rule(
                    p.signature.params[*after as usize].id == TypeId::STR,
                    "a cursor that is no `str`",
                )?;
                count_of_rows(*size, &p.signature)?;
                self.order(order, takes_over, &scope)?;
                true
            }
            Answer::Batches { size, order } => {
                count_of_rows(*size, &p.signature)?;
                self.order(order, takes_over, &scope)?;
                true
            }
            Answer::Affected | Answer::Done => false,
        };
        rule(
            !makes_rows || takes_over || !first.rows.is_empty(),
            "an answer of rows that are not read",
        )?;
        p.on.map_or(Ok(()), |n| operand(n, &p.signature))?;
        rule(
            p.on.is_some() == literal.is_some_and(|l| l.database.is_some()),
            "a statement and its literal that do not both name a database",
        )?;
        if let Some(l) = literal {
            rule(
                p.steps.len() == 1 && first.refusals.is_empty(),
                "refusals or steps beside the text of an `sql`",
            )?;
            rule(
                matches!(
                    (l.terminal, &p.answer),
                    (SqlTerminal::All, Answer::Rows)
                        | (SqlTerminal::First, Answer::First)
                        | (SqlTerminal::One, Answer::One(None))
                        | (SqlTerminal::Scalar, Answer::Value)
                        | (SqlTerminal::Run, Answer::Affected)
                ),
                "an answer that the terminal of the literal does not give",
            )?;
        }
        self.accesses(&p.tables)?;
        all_named(&p.indexes)
    }

    pub(super) fn part_plan(&self, p: &PartPlan) -> Checked {
        self.signature(&p.signature)?;
        let scope = Scope {
            signature: &p.signature,
            keys: p.keys.len(),
            has_past: false,
            is_page: false,
            columns: None,
            splices: Splices::None,
        };
        p.base.map_or(Ok(()), |n| operand(n, &p.signature))?;
        for n in [p.limit, p.offset].into_iter().flatten() {
            count_of_rows(n, &p.signature)?;
        }
        if p.base.is_none() {
            first_part(p)?;
        }
        self.steps(&p.select, &scope)?;
        rule(
            p.select.first().is_none_or(|s| !s.rows.is_empty()),
            "a select that reads nothing",
        )?;
        let text = Scope {
            splices: match is_sql(p) {
                true => Splices::Text,
                false => Splices::None,
            },
            ..scope
        };
        self.fragments(&p.from, &p.parameters, &text)?;
        for fragments in [&p.filter, &p.needs] {
            self.fragments(fragments, &p.parameters, &scope)?;
        }
        p.keys.iter().try_for_each(|k| {
            named(&k.name)?;
            self.stored(&k.stored)?;
            for (pieces, is_past) in [
                (&k.value, false),
                (&k.order, false),
                (&k.past, true),
                (&k.same, true),
            ] {
                self.pieces(pieces, is_past, &p.parameters, &scope)?;
            }
            Ok(())
        })?;
        // It has no steps of its own, so none that comes before.
        self.parameters(&p.parameters, 0, p.select.len(), &scope)?;
        self.accesses(&p.tables)?;
        all_named(&p.indexes)
    }

    pub(super) fn table_entry(&self, t: &Table, before: Option<&Table>) -> Checked {
        place(&t.place)?;
        named(&t.name)?;
        stored_name(&t.stored)?;
        rule(
            before.is_none_or(|b| b.name < t.name),
            "a table that is not in the order of the names",
        )?;
        let count = t.columns.len();
        match t.key {
            TableKey::Generated => {
                let first = t.columns.first().map(|c| c.column);
                rule(
                    first == Some(ColumnType::Uuid),
                    "a table whose generated key is not its first column",
                )?;
            }
            TableKey::Declared(n) => {
                there("column", n, count)?;
                rule(
                    matches!(
                        t.columns[n as usize].column,
                        ColumnType::Text | ColumnType::Bigint
                    ),
                    "a declared key that is no `text` and no `bigint`",
                )?;
            }
        }
        let key = match t.key {
            TableKey::Generated => 0,
            TableKey::Declared(n) => n as usize,
        };
        rule(!t.columns[key].nullable, "a key that can be null")?;
        distinct(t.columns.iter().map(|c| &c.name), TWO_COLUMNS)?;
        distinct(
            t.columns.iter().map(|c| &c.stored),
            "two columns of one name in the database",
        )?;
        distinct(
            t.objects.iter().map(|o| &o.name),
            "two constraints or indexes of one name",
        )?;
        for c in &t.columns {
            named(&c.name)?;
            stored_name(&c.stored)?;
            digits(c.column)?;
            all_named(&c.cases)?;
            c.references.map_or(Ok(()), |t| self.table(t))?;
        }
        for o in &t.objects {
            stored_name(&o.name)?;
            let mut columns = o.columns.iter();
            columns.try_for_each(|c| there("column", *c, count))?;
            let column = the_column(t, o);
            match &o.kind {
                ObjectKind::Foreign { table, delete } => {
                    self.table(*table)?;
                    let own = column.filter(|c| c.references == Some(*table));
                    rule(
                        own.is_some(),
                        "a foreign key that is not about the column that names the table",
                    )?;
                    rule(
                        *delete != OnDelete::SetNull || own.is_some_and(|c| c.nullable),
                        "a deletion that makes a column null which cannot be",
                    )?;
                }
                ObjectKind::Cases => rule(
                    column.is_some_and(|c| !c.cases.is_empty()),
                    "a constraint for the cases of a column that has none",
                )?,
                ObjectKind::Refined(limits) => limits.iter().try_for_each(|l| match l {
                    Limit::Scale(n) => scale(Some(*n)),
                    Limit::Range { .. } | Limit::Count { .. } => Ok(()),
                })?,
                ObjectKind::Require { number, .. } => {
                    rule(*number > 0, "a `require` of a table without a number")?;
                }
                ObjectKind::PrimaryKey
                | ObjectKind::Unique
                | ObjectKind::Index { automatic: _ } => {}
            }
        }
        Ok(())
    }

    pub(super) fn literal_entry(&self, l: &SqlLiteral) -> Checked {
        place(&l.place)?;
        l.pieces.iter().try_for_each(|p| match p {
            SqlPiece::Text(_) | SqlPiece::Splice(None) => Ok(()),
            SqlPiece::Parameter(n) => there("parameter", *n, l.parameters.len()),
            SqlPiece::Splice(Some(s)) => self.literal(*s),
        })?;
        match l.terminal {
            SqlTerminal::Scalar => rule(
                matches!(*l.columns, [SqlColumn { required: true, .. }]),
                "a scalar without its one column",
            )?,
            SqlTerminal::Run | SqlTerminal::Fragment => {
                rule(l.columns.is_empty(), "columns of what reads no rows")?;
            }
            SqlTerminal::All | SqlTerminal::First | SqlTerminal::One => {
                l.columns.iter().try_for_each(|c| named(&c.name))?;
                distinct(l.columns.iter().map(|c| &c.name), TWO_COLUMNS)?;
            }
        }
        l.columns.iter().try_for_each(|c| digits(c.ty.column))?;
        l.parameters.iter().try_for_each(|p| digits(p.column))?;
        l.database.as_ref().map_or(Ok(()), |d| named(d))
    }
}

const TWO_COLUMNS: &str = "two columns of one name";

/// The name of a table, a column, a constraint or an index in the database.
fn stored_name(name: &str) -> Checked {
    named(name)?;
    let what = "a name in the database of more than 63 bytes";
    rule(name.len() <= 63, what)
}

fn digits(column: ColumnType) -> Checked {
    match column {
        ColumnType::Numeric { scale: digits } => scale(digits),
        _ => Ok(()),
    }
}

/// Whether the operand can say how many rows there are to be.
fn count_of_rows(n: u32, s: &Signature) -> Checked {
    operand(n, s)?;
    rule(
        s.params[n as usize] == Ty::of(TypeId::INT),
        "a number of rows that is no `int`",
    )
}

/// The clauses that a statement takes from its operands, and when.
fn splices(p: &StatementPlan) -> impl Iterator<Item = (When, u32, Clause)> + Clone {
    let fragments = p.steps.iter().flat_map(|s| &s.fragments);
    fragments.flat_map(|f| {
        f.pieces.iter().filter_map(|p| match p {
            Piece::Splice { operand, clause } => Some((f.when, *operand, *clause)),
            _ => None,
        })
    })
}

/// The one column that a constraint is about.
fn the_column<'t>(t: &'t Table, o: &Object) -> Option<&'t Column> {
    match *o.columns {
        [n] => t.columns.get(n as usize),
        _ => None,
    }
}

/// Whether it is the one part of an `Sql`, if it has the shape of one.
fn is_sql(p: &PartPlan) -> bool {
    p.base.is_none() && p.select.is_empty() && p.keys.is_empty()
}

/// Whether a part that goes on from no other has what makes it the first of a
/// query, or is the one part of an `Sql`.
fn first_part(p: &PartPlan) -> Checked {
    if is_sql(p) {
        rule(
            p.filter.is_empty() && p.needs.is_empty() && p.limit.or(p.offset).is_none(),
            "an `sql` value that has more than its text",
        )
    } else {
        rule(
            !p.select.is_empty() && !p.from.is_empty() && !p.keys.is_empty(),
            "a query without a select list, a table and the key of it",
        )?;
        rule(
            !p.tables.is_empty(),
            "a query that does not say which table it is about",
        )
    }
}

/// Whether step `step` has this column, where that is known: it is for the
/// first step of an `sql` literal.
fn column_of(step: usize, column: u32, scope: &Scope<'_>) -> Checked {
    match scope.columns {
        Some(count) if step == 0 => there("column", column, count),
        _ => Ok(()),
    }
}
