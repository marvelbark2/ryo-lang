//! The stored form of a table: what the database has to have (§17.8).
//!
//! The checker makes a [`Table`] of each `table` declaration, also where no
//! image is built: a migration is the difference between two lists of them. So
//! the only index in it is that of another table, a type is given as it is
//! written, and a default as a text. What the program alone uses of a table (its
//! row type, its policies as code) is not here.
//!
//! The tables of a program stand in the order of their names. *Interim:* the
//! name of a table of a dependency begins with the name of its package and a
//! `:`, as the names in [`crate::work`] do.
//!
//! ## Alternatives rejected
//!
//! - **The statements that create it**: a difference between two versions
//!   would have to be found in text.
//! - **References by name**: they could name what is not there, and each user
//!   would look them up again.

use crate::codec::Limit;
use crate::common::Place;
use crate::id::TableId;
use crate::statement::ColumnType;

/// A table (this module's notes).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Table {
    /// Its name in the program, qualified (this module's notes).
    pub name: Box<str>,
    /// Its name in the database.
    pub stored: Box<str>,
    /// Its key.
    pub key: TableKey,
    /// Its columns, as declared; a generated key before them.
    pub columns: Box<[Column]>,
    /// Its constraints and indexes.
    pub objects: Box<[Object]>,
    /// Which policies it states.
    pub policies: Policies,
    /// Where it is declared.
    pub place: Place,
}

/// The key of a table (§17.2).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TableKey {
    /// A UUID that the program makes, in the first column.
    Generated,
    /// The field in this column.
    Declared(u32),
}

/// Which policies a table states.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Policies {
    /// `policy read`.
    pub read: bool,
    /// `policy write`.
    pub write: bool,
    /// `policy create`.
    pub create: bool,
}

/// A column.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Column {
    /// The name of its field.
    pub name: Box<str>,
    /// Its name in the database.
    pub stored: Box<str>,
    /// Its type there.
    pub column: ColumnType,
    /// Whether it can be null.
    pub nullable: bool,
    /// What a new row has if the program does not say.
    pub default: Option<StoredDefault>,
    /// The type of the field, as it is written.
    pub shape: Box<str>,
    /// The names of the cases, if it is a plain enum.
    pub cases: Box<[Box<str>]>,
    /// The patterns that the program checks. The database knows nothing of
    /// them, so none of the objects is for one.
    pub patterns: Box<[Box<str>]>,
    /// The table whose rows it names.
    pub references: Option<TableId>,
}

/// The default of a column.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum StoredDefault {
    /// This constant, in its text form and without quotes.
    Constant(Box<str>),
    /// The program works it out for each row.
    Computed,
}

/// A constraint or an index.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Object {
    /// Its name in the database.
    pub name: Box<str>,
    /// The columns that it is about, in their order.
    pub columns: Box<[u32]>,
    /// What it is.
    pub kind: ObjectKind,
}

/// What a constraint or an index is.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum ObjectKind {
    /// The key.
    PrimaryKey,
    /// `unique`.
    Unique,
    /// A reference to the key of another table.
    Foreign {
        /// The table.
        table: TableId,
        /// What becomes of the row if the other one is deleted.
        delete: OnDelete,
    },
    /// An index.
    Index {
        /// Whether nobody asked for it: it is there because the column is a
        /// to-one relation.
        automatic: bool,
    },
    /// The column holds a case of its enum.
    Cases,
    /// The column keeps these bounds of its type.
    Refined(Box<[Limit]>),
    /// A `require` of the table.
    Require {
        /// Which one it is, from 1.
        number: u32,
        /// What an error says.
        message: Box<str>,
        /// The condition in SQL. *Interim:* the checker cannot write it and
        /// leaves `None`, and building the image fills it in.
        condition: Option<Box<str>>,
    },
}

/// What becomes of a row if the one that it refers to is deleted.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum OnDelete {
    /// It is deleted too.
    Cascade,
    /// The column becomes null.
    SetNull,
    /// The other one is not deleted.
    Restrict,
}
