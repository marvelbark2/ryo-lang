//! Whether the parts of a header say what the contents of its type say.

use super::decl::{HeaderPart, PartKind};
use crate::ty::{
    Column, ColumnKind, Contents, DefId, Field, TableDecl, TableKey, ToMany, Ty, TyKind, Types, Via,
};
use ryo_base::Symbol;

/// Compares in one pass over the parts: what a part says is taken off the
/// front of a list of what is still to be said, and at the end the lists are
/// empty.
pub(super) fn agree(types: &Types, def: DefId, parts: &[HeaderPart], contents: &Contents) -> bool {
    let params = types.decl_params(def);
    let (own, parts) = parts.split_at(params.len().min(parts.len()));
    let is_param = |(part, &name): (&HeaderPart, &Symbol)| {
        part.kind == PartKind::TypeParam && said(part) == (Some(name), None)
    };
    if own.len() != params.len() || !own.iter().zip(params).all(is_param) {
        return false;
    }
    match contents {
        Contents::Alias(ty) => {
            matches!(parts, [part] if part.kind == PartKind::Alias
                && said(part) == (None, Some(*ty)))
        }
        Contents::Record(record) => {
            let mut lines = record.invariants.len();
            fields(types, record.fields, None, parts, &mut |part| {
                part.kind == PartKind::Invariant && take(&mut lines)
            }) && lines == 0
        }
        Contents::Error(error) => {
            let mut status = 1;
            fields(types, error.fields, None, parts, &mut |part| {
                part.kind == PartKind::Status && take(&mut status)
            }) && status == 0
        }
        Contents::Opaque(opaque) => match opaque.fields {
            Some(own) => fields(types, own, None, parts, &mut |_| false),
            None => parts.is_empty(),
        },
        Contents::Enum(cases) => {
            let mut rest = parts;
            (0..).zip(cases).all(|(n, case)| {
                let Some((part, after)) = rest.split_first() else {
                    return false;
                };
                let next = after.iter().position(|part| part.kind == PartKind::Case);
                let (payload, others) = after.split_at(next.unwrap_or(after.len()));
                rest = others;
                part.kind == PartKind::Case
                    && said(part) == (Some(case.name), None)
                    && fields(types, case.payload, Some(n), payload, &mut |_| false)
            }) && rest.is_empty()
        }
        Contents::Table(own) => table(types, def, own, parts),
    }
}

/// The name and the type that a part has.
fn said(part: &HeaderPart) -> (Option<Symbol>, Option<Ty>) {
    (part.name.map(|name| name.symbol), part.ty.map(|ty| ty.ty))
}

fn take(left: &mut usize) -> bool {
    let is_left = *left > 0;
    *left = left.saturating_sub(1);
    is_left
}

/// Whether the parts are the fields of `record`, a `...T` standing for those
/// of `T`. Any other part is left to `other`.
fn fields(
    types: &Types,
    record: Ty,
    case: Option<u32>,
    parts: &[HeaderPart],
    other: &mut dyn FnMut(&HeaderPart) -> bool,
) -> bool {
    let mut left: &[Field] = types.fields(record).unwrap_or_default();
    parts.iter().all(|part| match part.kind {
        PartKind::Field(of) if of == case => {
            let Some((field, rest)) = left.split_first() else {
                return false;
            };
            left = rest;
            said(part) == (Some(field.name), Some(field.ty))
        }
        PartKind::Spread => {
            let Some(ty) = part.ty else { return false };
            let brought = types.fields(ty.ty).unwrap_or_default();
            let holds = left.starts_with(brought) && part.name.is_none();
            left = left.get(brought.len()..).unwrap_or_default();
            holds
        }
        _ => other(part),
    }) && left.is_empty()
}

fn table(types: &Types, def: DefId, table: &TableDecl, parts: &[HeaderPart]) -> bool {
    let mut columns = table.columns.iter().peekable();
    let mut many = table.many.iter().peekable();
    let mut uniques = table.uniques.iter();
    let mut indexes = table.indexes.iter();
    let mut policies = table.policies.iter();
    let mut lines = table.invariants.len();
    // What the name of a part that follows another one belongs to.
    let mut stored = table.stored_name;
    let mut via: Option<&ToMany> = None;
    let mut key: &[u32] = &[];
    let mut holds = true;
    for part in parts {
        let (name, ty) = said(part);
        // A part that follows another one follows it at once.
        let follows = matches!(
            part.kind,
            PartKind::StoredName | PartKind::Via | PartKind::KeyColumn
        );
        if !follows {
            holds &= stored.is_none() && key.is_empty();
            via = None;
        }
        holds &= match part.kind {
            PartKind::Column => columns.next().is_some_and(|column| {
                stored = column.stored_name;
                name == Some(column.name) && ty.is_some_and(|ty| is_column(types, column, ty))
            }),
            PartKind::ToMany => many.next().is_some_and(|relation| {
                via = Some(relation);
                let element = ty.map(|ty| types.kind(ty));
                name == Some(relation.name)
                    && leads_back(types, def, relation)
                    && matches!(element, Some(TyKind::List(row))
                        if types.row_table(row) == Some(relation.target))
            }),
            PartKind::Via => via.take().is_some_and(|relation| match relation.via {
                Via::Field(field) => name == Some(field),
                Via::Table { .. } => name.is_some(),
            }),
            PartKind::StoredName => name.is_some() && stored.take() == name,
            PartKind::Index | PartKind::Unique => {
                let next = match part.kind {
                    PartKind::Index => indexes.next(),
                    _ => uniques.next(),
                };
                key = next.map_or(&[], Vec::as_slice);
                next.is_some()
            }
            PartKind::KeyColumn => key.split_first().is_some_and(|(&n, rest)| {
                key = rest;
                let column = table.columns.get(n as usize);
                column.is_some_and(|column| name == Some(column.name))
            }),
            PartKind::Policy(action) => policies.next().is_some_and(|p| p.action == action),
            PartKind::Invariant => take(&mut lines),
            PartKind::TypeParam
            | PartKind::Alias
            | PartKind::Field(_)
            | PartKind::Spread
            | PartKind::Case
            | PartKind::Status => false,
        };
    }
    let all = columns.next().is_none()
        && many.next().is_none()
        && uniques.next().is_none()
        && indexes.next().is_none()
        && policies.next().is_none();
    let has_key = match table.key {
        TableKey::Generated => true,
        TableKey::Column(n) => (n as usize) < table.columns.len(),
    };
    holds && all && has_key && lines == 0 && stored.is_none() && key.is_empty()
}

/// Whether the relations that a to-many relation is found by exist, and lead
/// to the two tables.
fn leads_back(types: &Types, def: DefId, relation: &ToMany) -> bool {
    match relation.via {
        Via::Field(field) => types.to_one(relation.target, field) == Some(def),
        Via::Table { table, near, far } => {
            types.to_one(table, near) == Some(def)
                && types.to_one(table, far) == Some(relation.target)
        }
    }
}

/// Whether a column of this written type is the one of the table: a relation
/// is written with the other table's name, and stored as its id.
fn is_column(types: &Types, column: &Column, written: Ty) -> bool {
    match column.kind {
        ColumnKind::Stored => written == column.ty,
        ColumnKind::ToOne { target, .. } => {
            types.row_table(types.without_null(written)) == Some(target)
                && types.is_nullable(written) == types.is_nullable(column.ty)
        }
    }
}
