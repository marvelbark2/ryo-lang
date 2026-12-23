//! Statements, parts of queries, tables and `sql` literals.

use ryo_plan::literal::{SqlColumn, SqlLiteral, SqlPiece, SqlTerminal, SqlType};
use ryo_plan::statement::{
    Access, Answer, Clause, ColumnType, Fragment, Key, Order, Parameter, PartPlan, Piece, Refusal,
    RowError, RowNode, StatementPlan, Step, Stored, Value, When,
};
use ryo_plan::table::{
    Column, Object, ObjectKind, OnDelete, Policies, StoredDefault, Table, TableKey,
};

use super::pack::{bodies, choices, records};
use crate::lir::wire::{Bytes, Malformed, Wire};

bodies! {
    StatementPlan { place, literal, steps, answer, on, tables, indexes; signature }
    PartPlan {
        place, base, select, from, filter, keys, needs, limit, offset, parameters, tables,
        indexes; signature
    }
}

records! {
    Step { fragments, parameters, rows, refusals }
    Key { name, value, stored, order, past, same }
    Fragment { when, pieces }
    Parameter { value, stored, field }
    Stored { column, array, json }
    Refusal { column, error }
    Order { keys, text }
    Access { table, write }

    Table { place, name, stored, key, columns, objects, policies }
    Policies { read, write, create }
    Column { name, stored, column, nullable, default, shape, cases, patterns, references }
    Object { name, columns, kind }

    SqlLiteral { place, pieces, parameters, terminal, columns, sudo, database }
    SqlColumn { name, ty, required }
    SqlType { column, array, nullable }
}

/// The key of an order: its column and its type.
impl<'a> Wire<'a> for (u32, Stored) {
    fn put(&self, out: &mut Vec<u8>) {
        self.0.put(out);
        self.1.put(out);
    }

    fn get(b: &mut Bytes<'a>) -> Result<(u32, Stored), Malformed> {
        Ok((b.u32()?, Stored::get(b)?))
    }
}

choices! {
    When, "condition of a fragment" {
        0 Always,
        1 If { operand, is },
        2 Past,
        3 Enforced,
    }
    Piece, "piece of a statement" {
        0 Sql(text),
        1 Parameter(parameter),
        2 Alias(alias),
        3 Splice { operand, clause },
    }
    Clause, "clause" {
        0 Select,
        1 From,
        2 Where,
        3 Past,
        4 Order,
        5 Limit,
        6 Offset,
        7 Needs,
        8 Unlimited,
    }
    Value, "value of a parameter" {
        0 Operand(operand),
        1 Field { operand, field },
        2 Keys { step, column },
        3 Position(key),
        4 PageSize,
        5 Computed(function),
        6 Limit(operand),
        7 Offset(operand),
    }
    ColumnType, "type of a column" {
        0 Boolean,
        1 Bigint,
        2 Numeric { scale },
        3 DoublePrecision,
        4 Text,
        5 Bytea,
        6 Timestamptz,
        7 Date,
        8 Uuid,
        9 Jsonb,
    }
    RowNode, "row node" {
        0 Column { column, ty, stored },
        1 Record { ty, fields, present },
        2 Rows { ty, step, parent, child },
    }
    RowError, "error of a row" {
        0 Forbidden,
        1 NotFound(table),
        2 Conflict(field),
    }
    Answer, "answer of a statement" {
        0 Rows,
        1 First,
        2 One(table),
        3 Value,
        4 Affected,
        5 Done,
        6 Page { after, size, order },
        7 Batches { size, order },
    }
    TableKey, "key of a table" {
        0 Generated,
        1 Declared(column),
    }
    StoredDefault, "default of a column" {
        0 Constant(text),
        1 Computed,
    }
    ObjectKind, "object of a table" {
        0 PrimaryKey,
        1 Unique,
        2 Foreign { table, delete },
        3 Index { automatic },
        4 Cases,
        5 Refined(limits),
        6 Require { number, message, condition },
    }
    OnDelete, "action on a delete" {
        0 Cascade,
        1 SetNull,
        2 Restrict,
    }
    SqlPiece, "piece of a literal" {
        0 Text(text),
        1 Parameter(parameter),
        2 Splice(literal),
    }
    SqlTerminal, "terminal of a literal" {
        0 All,
        1 First,
        2 One,
        3 Scalar,
        4 Run,
        5 Fragment,
    }
}
