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
///
/// There is one for each literal of the source, and one for each terminal that
/// is applied to an `Sql` which is a value ([`StatementPlan::literal`]). The
/// text of the second kind is not known before the program runs, as that of any
/// literal with a [`SqlPiece::Splice`] of `None`. No database can be asked
/// about such a text in advance.
///
/// [`StatementPlan::literal`]: crate::statement::StatementPlan::literal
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
    /// The qualified name of the `let` with the other `Database` that it is for;
    /// `None` for the application's own. *Interim:* what the option `on` of a
    /// terminal names is always a top-level `let` (§20.6(2)), so this is known
    /// for every literal that has [`StatementPlan::on`].
    ///
    /// [`StatementPlan::on`]: crate::statement::StatementPlan::on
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
    /// Whether the answer has to have it (§20.2(1)). It does not if the column
    /// is that of an optional field or of one with a default (§5.4(7)). A field
    /// that is only nullable needs its column. That of a scalar is required.
    pub required: bool,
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
