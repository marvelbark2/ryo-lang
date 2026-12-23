//! The relations of a table (§17.3).

use crate::ty::{Column, ColumnKind, DefId, ToMany, Types};
use ryo_base::Symbol;

/// What a relation leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Relation {
    /// The other table.
    pub target: DefId,
    /// Whether it leads to a list of rows.
    pub many: bool,
    /// Whether it may lead to no row. A relation to many never does: its list
    /// is empty then.
    pub nullable: bool,
}

/// The relation that a table has under a name; `None` for a stored column,
/// for `id`, for a name that it does not have and for a definition that is
/// no table with contents.
///
/// This is the one place that knows which names of a table are relations.
/// What follows them, here and later in expressions, asks it.
#[must_use]
pub fn relation(types: &Types, table: DefId, name: Symbol) -> Option<Relation> {
    let table = types.table(table)?;
    match table.column(name) {
        Some(column) => of_column(types, column),
        None => table.to_many(name).map(of_many),
    }
}

pub(super) fn of_column(types: &Types, column: &Column) -> Option<Relation> {
    match column.kind {
        ColumnKind::Stored => None,
        ColumnKind::ToOne { target, .. } => Some(Relation {
            target,
            many: false,
            nullable: types.is_nullable(column.ty),
        }),
    }
}

pub(super) const fn of_many(relation: &ToMany) -> Relation {
    Relation {
        target: relation.target,
        many: true,
        nullable: false,
    }
}
