//! The `sql` literals of a program: what is checked against a database.
//!
//! As a [`Table`](crate::table::Table), an [`SqlLiteral`] is made by the
//! checker, also where no image is built. It has what it takes to ask a
//! database whether the text is right, and to say so at the right place in the
//! source: the text, the types of its holes, and the columns that the program
//! reads. How a literal is run is a
//! [`StatementPlan`](crate::statement::StatementPlan) or, where it is a value,
//! a [`PartPlan`](crate::statement::PartPlan).
//!
//! ## Alternatives rejected
//!
//! - **The finished text**: a literal inside a hole of another belongs to the
//!   text, and may be known only when the program runs.
//! - **A list in the driver, made by going over the plans**: `ryo check` has
//!   no plans.

use crate::common::Place;
use crate::id::SqlId;
use crate::statement::ColumnType;

/// An `sql` literal (this module's notes).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct SqlLiteral {
    /// Its text and its holes.
    pub pieces: Box<[SqlPiece]>,
    /// The types of the values in its holes.
    pub parameters: Box<[SqlType]>,
    /// What is done with it.
    pub terminal: SqlTerminal,
    /// The columns that the program reads.
    pub columns: Box<[SqlColumn]>,
    /// Whether it stands inside of `sudo`.
    pub sudo: bool,
    /// The qualified name of the `let` with the other `Database` that it is for.
    pub database: Option<Box<str>>,
    /// Where it begins.
    pub place: Place,
}

/// A piece of an `sql` literal.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum SqlPiece {
    /// This text.
    Text(Box<str>),
    /// A value: a parameter.
    Parameter(u32),
    /// Another literal, if it is known which.
    Splice(Option<SqlId>),
}

/// A column that the program reads of the answer.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct SqlColumn {
    /// Its name, by which it is found. That of a scalar may be empty, since it
    /// is the only one.
    pub name: Box<str>,
    /// Its type.
    pub ty: SqlType,
}

/// The type of a value in an `sql` literal.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct SqlType {
    /// The type of the column.
    pub column: ColumnType,
    /// Whether it is an array of these.
    pub array: bool,
    /// Whether it can be null.
    pub nullable: bool,
}

/// What is done with an `sql` literal (§20.3).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SqlTerminal {
    /// `.all(T)`.
    All,
    /// `.first(T)`.
    First,
    /// `.one(T)`.
    One,
    /// `.scalar(T)`.
    Scalar,
    /// `.run()`.
    Run,
    /// Nothing here: it is a value, and may be a part of another.
    Fragment,
}
