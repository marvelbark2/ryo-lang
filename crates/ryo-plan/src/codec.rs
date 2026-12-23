//! Codec programs: how the values of a type are read and written.
//!
//! There is one program for each type that crosses a [`Boundary`], and it
//! serves every format and both directions. It is a list of [`Node`]s, each of
//! which names only earlier ones. The last is the root, so whoever wants to
//! compile a program goes over the list once, and nobody has to recurse to
//! understand it. A type that contains itself is a program with a
//! [`Shape::Program`] in it, which names another program or its own.
//!
//! # Who runs one says where
//!
//! The program states what the type demands. What differs from place to place
//! is told by the [`Boundary`] that is passed with it: the format, whether a
//! member that no field has is an error, and whether the [`Check`]s run when
//! a value is read. A value from a column of the database is not checked
//! again.
//!
//! # What follows from a node
//!
//! - A `null` is read and written where the type of the node is nullable.
//! - A field that is absent where a value is read has its default if there is
//!   one ([`Presence::Default`]). Otherwise it stays absent if it is optional,
//!   *interim* also if it is nullable as well. Otherwise it is `null` if its
//!   type is nullable, and else a problem.
//! - The members of an object are written in the order of the fields in the
//!   program, which is that of the declaration. [`Field::field`] is the index
//!   by which the object of the program is read, and need not be the same.
//! - [`Limit::Scale`] is also an instruction for the writer: so many digits.
//! - An `id` is read as the key it is. A route brings a
//!   [`Resolve`](crate::route::Resolve) for each table with a read policy whose
//!   `id`s it can be sent: those keys are looked up when all else is read. For
//!   other tables, and elsewhere, the key is taken as it stands.
//!
//! # Errors
//!
//! What is thrown is known by its static type to be an `Error` and no more, and
//! a field of a record can have that type too (§5.7(4)). Such a node is a
//! [`Shape::Leaf`] of the type [`TypeId::ERROR`]. Whoever writes it takes the
//! type of the value itself, and runs the program that the image has for writing
//! that type as JSON; whoever makes the body of a failed response does the same
//! (§13.6(1)). So lowering makes a program with a [`Shape::Error`] for every
//! error that is declared and for every standard error, and gives it to the type
//! for that. The source need not name a standard error for it to be thrown: the
//! runtime throws some by itself.
//!
//! [`TypeId::ERROR`]: crate::id::TypeId::ERROR
//!
//! ## Alternatives rejected
//!
//! - **One program for each format and direction**: up to six for a type,
//!   which say the same of names, order and refinements.
//! - **A tree of boxed nodes**: a type nested deeply enough would exhaust the
//!   stack of whoever reads, compares or drops it, and an image is read
//!   before anyone trusts it.
//! - **The program as generated code**: smaller steps than an interpreter
//!   needs, one form for each back end, and nothing to print.
//! - **Finding everything in the type table**: it has no refinements, no
//!   defaults and no order of output, and a type there does not say which of
//!   its recursive uses to cut.

use crate::common::{DefaultValue, Place, Ty};
use crate::id::{CodecId, FuncId, PatternId, TableId};

/// A codec program (this module's notes).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct CodecPlan {
    /// The nodes, the root last. There is one at least.
    pub nodes: Box<[Node]>,
    /// The type, or the use of it that needed the program.
    pub place: Place,
}

impl CodecPlan {
    /// The node of the whole value. A program that was checked has one.
    pub fn root(&self) -> Option<&Node> {
        self.nodes.last()
    }
}

/// How the values of one type are read and written.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Node {
    /// The type.
    pub ty: Ty,
    /// What it is made of.
    pub shape: Shape,
    /// What a value has to fulfil beside its type, in the order in which it is
    /// tried.
    pub checks: Box<[Check]>,
}

/// What a value is made of. A plain number is the index of an earlier node of
/// the same program.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Shape {
    /// A value without parts. Its type says which: a scalar, a text, a plain
    /// enum, `json`, an opaque type, or an `Error` of any type (this module's
    /// notes).
    Leaf,
    /// An `id` of this table.
    Id(TableId),
    /// A list of what this node reads.
    List(u32),
    /// A map.
    Map {
        /// The node of a key.
        key: u32,
        /// The node of a value.
        value: u32,
    },
    /// A record. The row of a table is none: no program reads or writes one.
    Record(Box<[Field]>),
    /// An enum with payloads, whose cases stand as they were declared.
    Enum(Box<[Case]>),
    /// An error, which is only ever written.
    Error {
        /// Its name.
        name: Box<str>,
        /// Its status, 400 to 599.
        status: u16,
        /// Its fields.
        fields: Box<[Field]>,
    },
    /// Whatever another program reads, or this one again.
    Program(CodecId),
}

/// A field of a record, of a case or of an error.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Field {
    /// Its name outside of the program.
    pub name: Box<str>,
    /// Its index in the static type.
    pub field: u32,
    /// The node of its value.
    pub node: u32,
    /// What its absence means.
    pub presence: Presence,
}

/// A case of an enum with payloads.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Case {
    /// Its name.
    pub name: Box<str>,
    /// Its payload.
    pub fields: Box<[Field]>,
}

/// The names that no field of an error has (§5.7(3)): they are taken in the
/// body of a failed response.
pub(crate) const OF_EVERY_ERROR: [&str; 6] =
    ["status", "name", "type", "title", "detail", "instance"];

/// What it means that a field is absent where a value is read.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Presence {
    /// A problem, unless the type of the field is nullable: it is `null` then.
    Required,
    /// Nothing: the field is absent in the value too, and is not written. That
    /// its type may be nullable makes no difference: `null` is one value, and
    /// absent another.
    Optional,
    /// The field has its default. One that is computed is given no arguments.
    Default(DefaultValue),
}

/// A condition on a value.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Check {
    /// A bound of a refinement.
    Limit(Limit),
    /// The whole text matches this pattern.
    Pattern(PatternId),
    /// A `require` of a record type.
    Require {
        /// Takes the record and gives a `bool`.
        test: FuncId,
        /// What a problem says.
        message: Box<str>,
    },
}

/// A bound of a refinement (§5.5).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Limit {
    /// The value lies between two others.
    Range {
        /// The least value.
        low: Option<Number>,
        /// The greatest value, or the first one past it.
        high: Option<Number>,
        /// Whether `high` itself is out of the range.
        below: bool,
    },
    /// How long a text is in characters, how long bytes are, or how many
    /// elements or entries there are. Both ends are allowed.
    Count {
        /// The least number.
        low: u64,
        /// The greatest number.
        high: Option<u64>,
    },
    /// A `decimal` has at most so many digits after the point, and is written
    /// with exactly so many: 18 at most.
    Scale(u8),
}

/// A bound of a range.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Number {
    /// An `int`.
    Int(i64),
    /// A `decimal`, in units of 10⁻¹⁸.
    Decimal(i128),
    /// A `float`, by its bits.
    Float(u64),
    /// A `duration`, in microseconds.
    Duration(i64),
}

/// The place at which a value enters or leaves the program. It is passed to
/// whoever runs a codec program and stands in no plan.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Boundary {
    /// A segment of a path.
    Path,
    /// A value of a query string.
    Query,
    /// A field of a submitted form.
    Form,
    /// A variable of the environment.
    Environment,
    /// The body of a request.
    Body,
    /// A message of a socket, from the client or to it.
    Message,
    /// The body of a response, or an item of a stream. What a program writes as
    /// JSON for itself (§26.7) is written as here.
    Response,
    /// What a client function sends in a body, and the answer to it. A `json`
    /// that the program decodes for itself (§26.7) is read as here.
    Client,
    /// The stored arguments of a job, or a stored event.
    Work,
    /// A message of a topic.
    Topic,
    /// A column of the database that holds `jsonb`.
    Row,
}

/// The form that a [`Boundary`] gives to values.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Format {
    /// Text forms (§24.2).
    Text,
    /// JSON (§24.3).
    Json,
    /// JSON as a column holds it (§17.8(2)).
    Column,
}

impl Boundary {
    /// All of them.
    pub const ALL: [Boundary; 11] = [
        Boundary::Path,
        Boundary::Query,
        Boundary::Form,
        Boundary::Environment,
        Boundary::Body,
        Boundary::Message,
        Boundary::Response,
        Boundary::Client,
        Boundary::Work,
        Boundary::Topic,
        Boundary::Row,
    ];

    /// The format of values there.
    pub const fn format(self) -> Format {
        match self {
            Boundary::Path | Boundary::Query | Boundary::Form | Boundary::Environment => {
                Format::Text
            }
            Boundary::Body
            | Boundary::Message
            | Boundary::Response
            | Boundary::Client
            | Boundary::Work
            | Boundary::Topic => Format::Json,
            Boundary::Row => Format::Column,
        }
    }

    /// Whether a member that no field has is a problem. Elsewhere it is passed
    /// over.
    pub const fn refuses_unknown(self) -> bool {
        matches!(self, Boundary::Body | Boundary::Message)
    }

    /// Whether the checks of the nodes run when a value is read.
    pub const fn runs_checks(self) -> bool {
        !matches!(self, Boundary::Row)
    }
}

impl Node {
    /// A node without checks.
    pub fn new(ty: impl Into<Ty>, shape: Shape) -> Node {
        Node {
            ty: ty.into(),
            shape,
            checks: Box::default(),
        }
    }

    /// A value without parts.
    pub fn leaf(ty: impl Into<Ty>) -> Node {
        Node::new(ty, Shape::Leaf)
    }

    /// The same node with these checks.
    pub fn with(self, checks: impl Into<Box<[Check]>>) -> Node {
        Node {
            checks: checks.into(),
            ..self
        }
    }
}

impl Field {
    /// A field that has to be there.
    pub fn required(name: impl Into<Box<str>>, field: u32, node: u32) -> Field {
        Field {
            name: name.into(),
            field,
            node,
            presence: Presence::Required,
        }
    }

    /// A field that may be absent.
    pub fn optional(name: impl Into<Box<str>>, field: u32, node: u32) -> Field {
        Field {
            presence: Presence::Optional,
            ..Field::required(name, field, node)
        }
    }

    /// A field with a default.
    pub fn default(name: impl Into<Box<str>>, field: u32, node: u32, value: DefaultValue) -> Field {
        Field {
            presence: Presence::Default(value),
            ..Field::required(name, field, node)
        }
    }
}
