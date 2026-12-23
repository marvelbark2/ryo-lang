//! Statements, and the parts of a query that is built at run time.
//!
//! # A statement
//!
//! A [`StatementPlan`] is text for the database with everything around it:
//! what is sent with it, what comes back, and who checks what. The text is a
//! list of [`Fragment`]s, because a condition of the source that is known not
//! to matter before the statement is sent is left out of it, and an optional
//! filter then costs the database nothing. Leaving fragments out is called
//! *folding* here.
//!
//! The code that runs the plan passes operands ([`Signature::params`]), and a
//! plain number called an operand is one of them.
//!
//! ## Steps
//!
//! The first [`Step`] is the statement. Each one after it reads a level of
//! rows that belong to many rows of an earlier step, for all of those at once:
//! [`Value::Keys`] sends the column that tells the parents apart, and
//! [`RowNode::Rows`] puts the rows to their parents. So the steps of the plan
//! bound how many statements are sent, however many rows there are
//! ([`StatementPlan::bound`]).
//!
//! ## Parameters
//!
//! A [`Piece::Parameter`] prints as `$` and a number. Parameters are numbered
//! when folding is done, in the order in which the text uses them first, and
//! one that is used again keeps its number. One that no kept fragment uses is
//! not sent, and a [`Value::Computed`] that is not sent is not computed.
//!
//! The parameters of the parts that are spliced in are numbered together with
//! those of the statement. `Parameter(0)` of a part, of a step of its
//! `select` and of the statement are three parameters. A part that gives
//! several clauses, or one clause twice, sends each of its own once.
//!
//! ## Rows
//!
//! [`Step::rows`] says how a row of the answer becomes a value: a list of
//! nodes that name earlier ones, the root last, as in a codec program. Before
//! a row is read, the [`Step::refusals`] are looked at in their order. The
//! first whose column holds false ends the statement with its error. A
//! statement that changes something works its refusals out before it changes a
//! row, and changes none if there is one.
//!
//! # A query that is a value
//!
//! A `query<T>` or an `Sql` that the program passes around is a chain of
//! [`PartPlan`]s that were run, each on the one before it ([`PartPlan::base`]).
//! What the source shows together is one part. The chain never reaches the
//! database by itself: a statement splices it in, clause by clause
//! ([`Piece::Splice`]), and what each clause puts there is said at
//! [`Clause`].
//!
//! The first part of a query has the table in `from`, a `select`, and the key
//! of the table as the last of its `keys`. An `Sql` is a chain of one part, whose
//! text is all in `from` and which has neither `select` nor `keys`. That text
//! may splice the `from` of others.
//!
//! *Interim:* on a chain that has a limit or an offset, a part that lists a
//! condition or a key is a fault, `internal`. So is a second limit, and a second
//! offset; one of each is fine, whichever comes first. The fault is raised when
//! the part is made, by what the part lists and not by what folding keeps of it:
//! whether a program is wrong does not hang on the values it has today.
//!
//! A statement that splices a [`Clause::Select`] takes over the rows, the
//! refusals and the further steps of the chain's last `select`, and has none
//! of its own.
//!
//! A `for` over a query value needs no plan of a statement. It sends the
//! clauses from [`Clause::Select`] to [`Clause::Offset`] in the order of the
//! enum, with the keywords between them. [`Clause::Past`] has no keyword: from
//! the second batch on it belongs to the condition, in parentheses and after an
//! `and`, and before that it is not sent. Inside a transaction it reads row by
//! row, and otherwise in batches.
//!
//! In batches the limit of the text is `least($n, l)`, where `$n` is the size
//! of a batch, sent as a `bigint`, and `l` what [`Clause::Limit`] gives, which
//! may be `null`. A statement that splices a chain into [`Answer::Batches`]
//! says the same. So each batch reads the smaller of its size and what is left
//! of the limit. The last batch is the one that has fewer rows than that, or
//! the one that leaves nothing of the limit.
//!
//! ## Aliases
//!
//! Alias 0 is the table that the chain is about, in every part, and also in the
//! first step of a statement that splices the chain in. All others belong to
//! the part, or to the statement, that uses them.
//!
//! In the text an alias is `a` and a number. Alias 0 is `a0`, and the others are
//! numbered from 1, when the parts have come together, in the order in which
//! the text uses them first. Each step has a text of its own, and begins anew.
//!
//! ## One text
//!
//! What is said here and at [`Clause`] leaves one text for a chain and its
//! conditions, so two runtimes prepare the same statements. This is a query of
//! two parts with a condition each, ordered by a day and then by its key, on a
//! later page. The lines are broken here only:
//!
//! ```sql
//! select a0.id, a0.words, a0.day, a0.id, true from pruning a0
//! where (a0.day >= $1) and (a0.tree_id = $2)
//! and ((a0.day < $3) or (a0.day = $3) and (a0.id > $4))
//! order by a0.day desc, a0.id limit $5
//! ```
//!
//! # Left open
//!
//! A query that has a limit can be read in pages. Whether the limit counts the
//! rows of all pages or of each is not settled. [`Value::Limit`] is
//! defined for batches, where there is one run of the query, and says nothing
//! of pages. No example has both. An offset is settled: see [`Answer::Page`].
//!
//! ## Alternatives rejected
//!
//! - **The whole text for each combination of conditions**: ten optional
//!   filters are a thousand texts.
//! - **`or $1 is null` in the text** in place of folding: the database would
//!   plan for both cases and use no index for either.
//! - **A tree of the statement** (tables, joins, expressions) that the runtime
//!   prints: the printer and all it knows of the dialect would be needed when
//!   the program runs. The compiler has it.
//! - **One statement for each level and parent**: the number of statements
//!   would grow with the data.
//! - **Chains without parts, as text with holes**: conditions, joins and
//!   limits of a later `where` have their places inside the text of an earlier
//!   one, so the text has to come apart into clauses anyway.

use crate::common::{Place, Signature, Ty};
use crate::id::{CodecId, FuncId, SqlId, TableId};

/// A statement (this module's notes).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct StatementPlan {
    /// The `sql` literal that it runs, if it is one. The columns of its first
    /// step are then the columns of the literal. Each is found in the answer
    /// by its name, and that of a scalar by being the only one.
    ///
    /// Every statement that applies a terminal to an `Sql` has one. If the
    /// `Sql` is a value that the program passes around, the terminal has an
    /// entry of its own in the list of literals, whose only piece is a
    /// [`SqlPiece::Splice`] of `None`, and the text of the statement is
    /// [`Clause::From`] of the operand.
    ///
    /// A column that the literal does not demand
    /// ([`SqlColumn::required`]) may be missing in the answer. A field of a
    /// [`RowNode::Record`] whose node is such a column is then absent. So a
    /// field with a default is read as an optional one, and the code after the
    /// statement fills the default in.
    ///
    /// [`SqlPiece::Splice`]: crate::literal::SqlPiece::Splice
    /// [`SqlColumn::required`]: crate::literal::SqlColumn::required
    pub literal: Option<SqlId>,
    /// The statement, and then the levels below it.
    pub steps: Box<[Step]>,
    /// What the rows become.
    pub answer: Answer,
    /// The operand that is the `Database` to which it goes, if that is not the
    /// application's own. Only an `sql` literal goes elsewhere, and its entry
    /// then names the same database ([`SqlLiteral::database`]).
    ///
    /// [`SqlLiteral::database`]: crate::literal::SqlLiteral::database
    pub on: Option<u32>,
    /// The tables that it reads or changes. An `sql` literal has none here:
    /// nobody reads its text to find out.
    pub tables: Box<[Access]>,
    /// The indexes that it was planned for, by their stored names. Nobody
    /// acts on them; they are there to be printed.
    pub indexes: Box<[Box<str>]>,
    /// What it takes and gives.
    pub signature: Signature,
    /// The expression.
    pub place: Place,
}

/// A part of a query that is a value (this module's notes). Its result is the
/// value.
///
/// The fragments of [`PartPlan::from`], [`PartPlan::filter`] and
/// [`PartPlan::needs`] and the pieces of [`PartPlan::keys`] use
/// [`PartPlan::parameters`]. A step of [`PartPlan::select`] has parameters of
/// its own.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct PartPlan {
    /// The operand that is the query it goes on from. The first part of a chain
    /// has none.
    pub base: Option<u32>,
    /// What a row is read as: steps as those of a statement, where the text of
    /// the first is the select list. The last one of a chain that is not empty
    /// counts.
    pub select: Box<[Step]>,
    /// The tables. All but the first one of a chain begin with their own blank
    /// or comma.
    pub from: Box<[Fragment]>,
    /// Conditions, all of which have to hold. Each fragment is one of them, and
    /// not a piece of one.
    pub filter: Box<[Fragment]>,
    /// By what the rows are ordered. The keys of a chain stand in the order of
    /// its parts, but the key of the table, which the first part has, goes to
    /// the end.
    pub keys: Box<[Key]>,
    /// For each row of another table that a condition or a key reads and that
    /// has to be there: whether this caller may read it. A row for which one
    /// is false is not filtered out. It is an error, or the row would be
    /// missing without a word. Each fragment is one of these questions.
    pub needs: Box<[Fragment]>,
    /// The operand that says how many rows there are at most.
    pub limit: Option<u32>,
    /// The operand that says how many rows are passed over.
    pub offset: Option<u32>,
    /// What is sent.
    pub parameters: Box<[Parameter]>,
    /// The tables that it reads. In the first part of a query the first of them
    /// is the table that the query is about, which is alias 0; it is there for
    /// [`Answer::One`]. The others stand in any order.
    pub tables: Box<[Access]>,
    /// As [`StatementPlan::indexes`].
    pub indexes: Box<[Box<str>]>,
    /// What it takes and gives.
    pub signature: Signature,
    /// The expression.
    pub place: Place,
}

/// A key by which a query is ordered.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Key {
    /// What it is, for the signature of a cursor: a cursor of one order is no
    /// cursor of another (§18.8(4)).
    ///
    /// The form is fixed, so that an order has one name whether one statement
    /// states it or several parts do: the qualified name of the table that the
    /// query is about, a dot, the key as a path from the row, and ` desc` if it
    /// descends. `Tree.planted desc`, `Tree.bed.name` and `Tree.id` are such
    /// names. For a key that is no path its expression takes the place of the
    /// path. *Interim:* a value of the program inside of that expression is
    /// written as `?`, so a cursor outlives a change of it.
    pub name: Box<str>,
    /// Its value in a row.
    pub value: Box<[Piece]>,
    /// The type of that value in the database.
    pub stored: Stored,
    /// It in an `order by`, with its direction.
    pub order: Box<[Piece]>,
    /// Holds for a row that this key puts after a position.
    pub past: Box<[Piece]>,
    /// Holds for a row that this key does not tell from the position.
    pub same: Box<[Piece]>,
}

/// One text for the database, and what is sent and read with it.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Step {
    /// The text.
    pub fragments: Box<[Fragment]>,
    /// What is sent.
    pub parameters: Box<[Parameter]>,
    /// How a row is read, the root last.
    pub rows: Box<[RowNode]>,
    /// Why a row may not be read, or a change not be made.
    pub refusals: Box<[Refusal]>,
}

/// A piece of text that is sent or left out as a whole.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Fragment {
    /// When it is sent.
    pub when: When,
    /// The text.
    pub pieces: Box<[Piece]>,
}

/// When a fragment is sent.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum When {
    /// Always.
    Always,
    /// If this operand, a `bool`, is `is`.
    If {
        /// The operand.
        operand: u32,
        /// The value that it has to have.
        is: bool,
    },
    /// If there is a position to go on from: a page whose `after` is not null,
    /// or a batch that is not the first.
    Past,
    /// Unless the statement is sent inside of `sudo`. It is a condition of a
    /// policy, merged in.
    Enforced,
}

/// A piece of the text of a statement.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Piece {
    /// This text.
    Sql(Box<str>),
    /// A parameter of the step, or of the part.
    Parameter(u32),
    /// The alias of a table.
    Alias(u32),
    /// A clause of a query value.
    Splice {
        /// The operand that is the query value.
        operand: u32,
        /// Which clause.
        clause: Clause,
    },
}

/// What a splice puts in of a chain of parts, without a keyword.
///
/// The chain is gone through from its first part to its last, and of each part
/// the fragments that are kept.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Clause {
    /// The text of the last `select`, then for a page or for batches the
    /// values of the keys in the order of [`Clause::Order`], then what
    /// [`Clause::Needs`] gives, with a comma and a blank between them. If the
    /// last column of a row is false, the statement ends with `Forbidden`. The
    /// row beyond a page is no such row ([`Value::PageSize`]).
    Select,
    /// Every fragment of `from`, one after the other, with nothing between them.
    From,
    /// Every fragment of `filter`, each in parentheses of its own, with ` and `
    /// between them, whether they are of one part or of several; `true` if
    /// none is kept.
    Where,
    /// That a row comes after the position. For one key it is the `past` of
    /// that key, without parentheses of its own. For more it is
    /// `(p) or (s) and (r)`, where `p` and `s` are the `past` and the `same` of
    /// the first key and `r` is what this gives for the others. For `day desc`
    /// and then `id` that is
    /// `(a0.day < $1) or (a0.day = $1) and (a0.id > $2)`. The text around it has
    /// parentheses, since there is an `or` outside of these.
    /// Without a position there is nothing to put in, so it stands in a
    /// fragment that is sent [`When::Past`].
    Past,
    /// The `order` of every key, that of the table last, with a comma and a
    /// blank between them.
    Order,
    /// The limit, sent as a `bigint`; `null` without one. For a later batch it
    /// is what the ones before have left of it.
    Limit,
    /// The offset, sent as a `bigint`; `null` without one, and for every batch
    /// but the first.
    Offset,
    /// Every `needs`, put together as [`Clause::Where`] does. A statement
    /// without a [`Clause::Select`] has it in an aggregate, and a [`Refusal`]
    /// for the column.
    Needs,
    /// No text. It is there to be checked: a chain that has a limit or an
    /// offset is a fault here. *Interim:* it stands in what cannot take account
    /// of them: `sum`, `min`, `max`, `avg`, `update` and `delete`.
    Unlimited,
}

/// A value that is sent.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Parameter {
    /// What it is.
    pub value: Value,
    /// The type as which it is sent.
    pub stored: Stored,
    /// The field that it writes, by its name in the program. If the database
    /// refuses a reference in the column of that name, the error is `Invalid`
    /// for the field. In any other column it is `Conflict`. A text that the
    /// database cannot hold (§17.8(7)) is `Invalid` for this field as well.
    ///
    /// A relation that is written with something the database works out of the
    /// old row has such a parameter too. No fragment uses it, so it is not sent,
    /// and nobody looks at its value: it is there to say that the field is
    /// written.
    pub field: Option<Box<str>>,
}

/// The type of a value in the database.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Stored {
    /// The type of the column.
    pub column: ColumnType,
    /// Whether it is an array of these.
    pub array: bool,
    /// How `jsonb` is read and written.
    pub json: Option<CodecId>,
}

impl Stored {
    /// A value of this type.
    pub const fn of(column: ColumnType) -> Stored {
        Stored {
            column,
            array: false,
            json: None,
        }
    }

    /// An array of values of this type.
    pub const fn array(column: ColumnType) -> Stored {
        Stored {
            array: true,
            ..Stored::of(column)
        }
    }

    /// A `jsonb` that holds what this codec program writes.
    pub const fn json(codec: CodecId) -> Stored {
        Stored {
            json: Some(codec),
            ..Stored::of(ColumnType::Jsonb)
        }
    }
}

/// A type of the reference engine that a column can have (§17.8(2)).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ColumnType {
    /// `boolean`.
    Boolean,
    /// `bigint`: an `int`, or a `duration` in microseconds.
    Bigint,
    /// `numeric`.
    Numeric {
        /// The digits after the point, if the type states them; if it does
        /// not, there are 18.
        scale: Option<u8>,
    },
    /// `double precision`.
    DoublePrecision,
    /// `text`, in the collation `C`.
    Text,
    /// `bytea`.
    Bytea,
    /// `timestamptz`.
    Timestamptz,
    /// `date`.
    Date,
    /// `uuid`.
    Uuid,
    /// `jsonb`.
    Jsonb,
}

/// What is sent as a parameter.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Value {
    /// An operand.
    Operand(u32),
    /// This field of every record of an operand that is a list, as an array.
    Field {
        /// The operand.
        operand: u32,
        /// The index of the field in the static type of a record.
        field: u32,
    },
    /// This column of every row that an earlier step has read, as an array. The
    /// row beyond a page is left out ([`Value::PageSize`]).
    Keys {
        /// The step.
        step: u32,
        /// The column.
        column: u32,
    },
    /// The value that a key of the order has at the position: in the cursor of
    /// a page, or in the row with which the batch before ended. In a statement the
    /// keys are those of its [`Order`], in a part its own.
    Position(u32),
    /// The size of a page and one more, so that it shows whether there is
    /// another. That is all the row beyond the page is for: it is dropped before
    /// anybody looks at its refusals, at the last column of [`Clause::Select`] or
    /// at its keys for a further step. If it is refused, the next page is.
    PageSize,
    /// What a policy reads of a context. The function takes no arguments and
    /// is called before the statement is sent.
    Computed(FuncId),
    /// An operand that is a limit. For a later batch it is what the ones before
    /// have left of it.
    Limit(u32),
    /// An operand that is an offset. For a later batch it is `null`.
    Offset(u32),
}

/// How a value is made of a row. A plain number is a column of the answer or
/// an earlier node of the same step, as each says.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum RowNode {
    /// The value of a column.
    Column {
        /// The column.
        column: u32,
        /// The type of the value.
        ty: Ty,
        /// Its type in the database.
        stored: Stored,
    },
    /// A record.
    Record {
        /// Its type.
        ty: Ty,
        /// The index of each field in the static type, with the node of its
        /// value.
        fields: Box<[(u32, u32)]>,
        /// The column that is false if there is no such row, for one that was
        /// joined and may be absent. The record is then `null`.
        present: Option<u32>,
    },
    /// The rows of a further step that belong to this one, as a list.
    Rows {
        /// The type of the list.
        ty: Ty,
        /// The step.
        step: u32,
        /// The column of this step that they have to match.
        parent: u32,
        /// The column of the other step that has to be equal to it.
        child: u32,
    },
}

/// A reason not to go on.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Refusal {
    /// The column, a `bool`. False is the reason.
    pub column: u32,
    /// The error that is thrown.
    pub error: RowError,
}

/// The error of a [`Refusal`].
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum RowError {
    /// `Forbidden`.
    Forbidden,
    /// `NotFound`, of a row of this table.
    NotFound(TableId),
    /// `Conflict`, about this field.
    Conflict(Box<str>),
}

/// What the rows of a statement become.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Answer {
    /// A list of all of them.
    Rows,
    /// The first, or `null`.
    First,
    /// The only one. Without a row it is `NotFound`, of this table if one is
    /// named. If none is and a [`Clause::Select`] is spliced in, it is the first
    /// of the tables of the chain's first part ([`PartPlan::tables`]): a
    /// function that is given a query does not know which table it is about.
    /// Otherwise the error names no table. A second row is a fault,
    /// `not_unique`.
    One(Option<TableId>),
    /// What the only row is read as: a count, say, or the value of a scalar.
    /// Without a row it is `null`. *Interim:* of several rows the first counts.
    /// A change that has refusals gives how many rows it changed like this,
    /// since its answer has a row anyway.
    Value,
    /// How many rows were changed, as the database reports it for the
    /// statement.
    Affected,
    /// Nothing.
    Done,
    /// A `Page`. *Interim:* a chain with an offset is a fault, `internal`, before
    /// anything is sent: nothing in the text of a page passes rows over, and the
    /// offset would be lost without a word.
    Page {
        /// The operand with the cursor, a `str` or `null`.
        after: u32,
        /// The operand with the size.
        size: u32,
        /// By what the rows are ordered.
        order: Order,
    },
    /// Lists of so many rows, one after the other, each from a statement of its
    /// own.
    Batches {
        /// The operand with the size.
        size: u32,
        /// By what the rows are ordered.
        order: Order,
    },
}

/// The order of a statement that can go on from a position. It is empty if a
/// spliced chain gives the order.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Order {
    /// The keys: the column of the answer that holds each, and its type.
    pub keys: Box<[(u32, Stored)]>,
    /// The names of the keys, for the signature of a cursor: each as
    /// [`Key::name`] has it, in the order of the keys, with a comma and a blank
    /// between them. Whoever pages through a chain puts the names of its keys
    /// together in the same way, in the order of [`Clause::Order`]. Batches
    /// have no cursor, and may leave them out.
    pub text: Box<str>,
}

/// A table that a statement or a part uses.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Access {
    /// The table.
    pub table: TableId,
    /// Whether its rows are changed.
    pub write: bool,
}

impl StatementPlan {
    /// How many statements go to the database at most, whatever the number of
    /// rows: one for each step, and as many again for each batch if the answer
    /// is [`Answer::Batches`]. `None` if a query value is spliced in, whose
    /// steps are known when the program runs, unless it is into an `sql`
    /// literal, where it is text and no more.
    pub fn bound(&self) -> Option<usize> {
        let splices = |p: &Piece| matches!(p, Piece::Splice { .. });
        let mut fragments = self.steps.iter().flat_map(|s| &s.fragments);
        let spliced = fragments.any(|f| f.pieces.iter().any(splices));
        (self.literal.is_some() || !spliced).then_some(self.steps.len())
    }
}

impl Fragment {
    /// A fragment.
    pub fn new(when: When, pieces: impl Into<Box<[Piece]>>) -> Fragment {
        Fragment {
            when,
            pieces: pieces.into(),
        }
    }

    /// One that is always sent.
    pub fn always(pieces: impl Into<Box<[Piece]>>) -> Fragment {
        Fragment::new(When::Always, pieces)
    }
}

impl Parameter {
    /// A parameter that writes no field.
    pub fn new(value: Value, stored: Stored) -> Parameter {
        Parameter {
            value,
            stored,
            field: None,
        }
    }

    /// A parameter that writes this field.
    pub fn writes(field: impl Into<Box<str>>, value: Value, stored: Stored) -> Parameter {
        Parameter {
            field: Some(field.into()),
            ..Parameter::new(value, stored)
        }
    }
}

impl From<&str> for Piece {
    fn from(text: &str) -> Piece {
        Piece::Sql(text.into())
    }
}
