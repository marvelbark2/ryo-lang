//! The rules of statements, parts, tables and `sql` literals.

use super::{Checked, Checker, Problem, all_named, named, operand, place, rule, there};
use crate::common::{Signature, Ty};
use crate::id::TypeId;
use crate::literal::{SqlLiteral, SqlPiece, SqlTerminal};
use crate::statement::{
    Access, Answer, Clause, ColumnType, Fragment, Order, Parameter, PartPlan, Piece, RowError,
    RowNode, StatementPlan, Step, Stored, Value, When,
};
use crate::table::{ObjectKind, Table, TableKey};

/// What the steps of a statement, or the select of a part, may name.
struct Scope<'a> {
    signature: &'a Signature,
    /// How many keys the order has.
    keys: usize,
    /// Whether there can be a position to go on from.
    has_position: bool,
    /// Whether the answer is a page.
    is_page: bool,
    /// How many columns the first step has, if that is known.
    columns: Option<usize>,
}

impl Checker<'_> {
    fn stored(&self, s: &Stored) -> Checked {
        self.codecs(s.json)?;
        rule(
            s.json.is_none() || s.column == ColumnType::Jsonb,
            "a codec for a column that is no `jsonb`",
        )
    }

    fn accesses(&self, all: &[Access]) -> Checked {
        all.iter().try_for_each(|a| self.table(a.table))
    }

    fn pieces(&self, all: &[Piece], parameters: usize, scope: &Scope<'_>) -> Checked {
        all.iter().try_for_each(|p| match p {
            Piece::Sql(_) | Piece::Alias(_) => Ok(()),
            Piece::Parameter(n) => there("parameter", *n, parameters),
            Piece::Splice { operand: n, clause } => {
                operand(*n, scope.signature)?;
                rule(
                    scope.has_position || *clause != Clause::Past,
                    "a position to go on from in what has no pages",
                )
            }
        })
    }

    fn fragments(&self, all: &[Fragment], parameters: usize, scope: &Scope<'_>) -> Checked {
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
                    scope.has_position,
                    "a fragment for a later page of what has no pages",
                )?,
            }
            self.pieces(&f.pieces, parameters, scope)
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
            match p.value {
                Value::Operand(n)
                | Value::Field {
                    operand: n,
                    field: _,
                }
                | Value::Limit(n)
                | Value::Offset(n) => operand(n, scope.signature),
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
            self.fragments(&step.fragments, step.parameters.len(), scope)?;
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
        let (keys, has_position, is_page) = match &p.answer {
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
            has_position,
            is_page,
            columns: literal.map(|l| l.columns.len()),
        };
        let first = p.steps.first();
        let first = first.ok_or(Problem::Rule("a statement without a step"))?;
        self.steps(&p.steps, &scope)?;
        let fragments = p.steps.iter().flat_map(|s| &s.fragments);
        let takes_over = fragments.flat_map(|f| &f.pieces).any(|p| {
            matches!(
                p,
                Piece::Splice {
                    clause: Clause::Select,
                    ..
                }
            )
        });
        rule(
            !takes_over
                || (p.steps.len() == 1 && first.rows.is_empty() && first.refusals.is_empty()),
            "rows, refusals or steps beside those of the query that is taken over",
        )?;
        let makes_rows = match &p.answer {
            Answer::Rows | Answer::First | Answer::Value => true,
            Answer::One(table) => {
                table.map_or(Ok(()), |t| self.table(t))?;
                true
            }
            Answer::Page { after, size, order } => {
                operand(*after, &p.signature)?;
                operand(*size, &p.signature)?;
                self.order(order, takes_over, &scope)?;
                true
            }
            Answer::Batches { size, order } => {
                operand(*size, &p.signature)?;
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
        self.accesses(&p.tables)?;
        all_named(&p.indexes)
    }

    pub(super) fn part_plan(&self, p: &PartPlan) -> Checked {
        self.signature(&p.signature)?;
        let scope = Scope {
            signature: &p.signature,
            keys: p.keys.len(),
            has_position: true,
            is_page: false,
            columns: None,
        };
        for n in [p.base, p.limit, p.offset].into_iter().flatten() {
            operand(n, &p.signature)?;
        }
        if p.base.is_none() {
            first_part(p)?;
        }
        self.steps(&p.select, &scope)?;
        rule(
            p.select.first().is_none_or(|s| !s.rows.is_empty()),
            "a select that reads nothing",
        )?;
        let count = p.parameters.len();
        for fragments in [&p.from, &p.filter, &p.needs] {
            self.fragments(fragments, count, &scope)?;
        }
        p.keys.iter().try_for_each(|k| {
            named(&k.name)?;
            self.stored(&k.stored)?;
            for pieces in [&k.value, &k.order, &k.past, &k.same] {
                self.pieces(pieces, count, &scope)?;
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
        named(&t.stored)?;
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
            TableKey::Declared(n) => there("column", n, count)?,
        }
        for c in &t.columns {
            named(&c.name)?;
            named(&c.stored)?;
            all_named(&c.cases)?;
            c.references.map_or(Ok(()), |t| self.table(t))?;
        }
        for o in &t.objects {
            named(&o.name)?;
            let mut columns = o.columns.iter();
            columns.try_for_each(|c| there("column", *c, count))?;
            match &o.kind {
                ObjectKind::Foreign { table, delete: _ } => self.table(*table)?,
                ObjectKind::Require { number, .. } => {
                    rule(*number > 0, "a `require` of a table without a number")?;
                }
                ObjectKind::PrimaryKey
                | ObjectKind::Unique
                | ObjectKind::Refined(_)
                | ObjectKind::Index { automatic: _ }
                | ObjectKind::Cases => {}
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
        if l.terminal == SqlTerminal::Scalar {
            rule(l.columns.len() == 1, "a scalar without its one column")?;
        } else {
            l.columns.iter().try_for_each(|c| named(&c.name))?;
        }
        l.database.as_ref().map_or(Ok(()), |d| named(d))
    }
}

/// Whether a part that goes on from no other has what makes it the first of a
/// query, or is the one part of an `Sql`.
fn first_part(p: &PartPlan) -> Checked {
    let is_sql = p.select.is_empty() && p.keys.is_empty();
    if is_sql {
        rule(
            p.filter.is_empty() && p.needs.is_empty() && p.limit.or(p.offset).is_none(),
            "an `sql` value that has more than its text",
        )
    } else {
        rule(
            !p.select.is_empty() && !p.from.is_empty() && !p.keys.is_empty(),
            "a query without a select list, a table and the key of it",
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
