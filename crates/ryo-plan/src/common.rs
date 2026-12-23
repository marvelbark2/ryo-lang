//! What plans of several kinds have in common.
//!
//! # What a plan does not hold
//!
//! There is no expression in a plan. What takes code to find out is a
//! [`FuncId`], a function that lowering made; what is constant is written
//! into the plan or is a [`ConstId`]; and an option whose value the program
//! works out when it starts is a [`LetId`]: lowering adds such a `let` after
//! the program's own. So whoever executes a plan needs no evaluator, and a
//! plan can be compared, printed and packed.
//!
//! Who makes a plan also fills in what the source left out: a plan never
//! says *the default*. *Interim:* the value of an option that is a `bool` has to
//! be in the source, so it is a plain `bool` here.
//!
//! ## Alternatives rejected
//!
//! - **A small language of expressions** for defaults and options: a second
//!   evaluator in each runtime, with rules that the first one has already.
//! - **`Option` for an option that was left out**: each runtime would state
//!   the default again, and two could differ.

use crate::id::{CodecId, ConstId, FuncId, LetId, TypeId};

/// A use of a type: the type, and whether `null` is a value.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Ty {
    /// The type without `null`.
    pub id: TypeId,
    /// Whether `null` is a value.
    pub nullable: bool,
}

impl Ty {
    /// `T`.
    #[inline]
    pub const fn of(id: TypeId) -> Ty {
        Ty {
            id,
            nullable: false,
        }
    }

    /// `T?`.
    #[inline]
    pub const fn nullable(id: TypeId) -> Ty {
        Ty { id, nullable: true }
    }
}

impl From<TypeId> for Ty {
    #[inline]
    fn from(id: TypeId) -> Ty {
        Ty::of(id)
    }
}

/// The most results that running a plan can have.
pub const MAX_RESULTS: usize = 2;

/// What the code that runs a plan passes and gets. An *operand* is one of the
/// parameters, by its place among them.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Signature {
    /// The types of the operands.
    pub params: Box<[Ty]>,
    /// The types of the results, at most [`MAX_RESULTS`].
    pub results: Box<[Ty]>,
    /// Whether running it can wait.
    pub waits: bool,
}

impl Signature {
    /// Of a plan that never waits.
    pub fn direct(params: impl Into<Box<[Ty]>>, results: impl Into<Box<[Ty]>>) -> Signature {
        Signature {
            params: params.into(),
            results: results.into(),
            waits: false,
        }
    }

    /// Of a plan that can wait.
    pub fn waiting(params: impl Into<Box<[Ty]>>, results: impl Into<Box<[Ty]>>) -> Signature {
        Signature {
            waits: true,
            ..Signature::direct(params, results)
        }
    }
}

/// Where something stands in the source.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Place {
    /// The file, by the name it has in the image's list of files. That it is
    /// in the list is not checked.
    pub file: Box<str>,
    /// The first character. The column counts characters.
    pub at: ryo_base::Position,
}

impl Place {
    /// The place at `line` and `column`, both from 0.
    pub fn new(file: impl Into<Box<str>>, line: u32, column: u32) -> Place {
        Place {
            file: file.into(),
            at: ryo_base::Position::new(line, column),
        }
    }
}

/// The value of an option.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Setting<T> {
    /// It was known when the program was built.
    Known(T),
    /// The value of this `let`, which is there once the program has started.
    Startup(LetId),
}

/// What stands for a value that was not given.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum DefaultValue {
    /// A constant.
    Constant(ConstId),
    /// What this function gives. Which arguments it takes is said where the
    /// default stands.
    Computed(FuncId),
}

/// What a body, a message or an item of a stream consists of.
///
/// Not every case can stand everywhere:
///
/// | Place | Cases |
/// |---|---|
/// | a [`ResultRow::Stream`] | [`Json`](Content::Json), [`Html`](Content::Html), [`Bytes`](Content::Bytes) |
/// | [`SocketPlan::incoming`], [`SocketPlan::outgoing`] | [`Json`](Content::Json), [`Bytes`](Content::Bytes) |
/// | a [`ClientAnswer::Value`] | [`Json`](Content::Json), [`Text`](Content::Text), [`Bytes`](Content::Bytes) |
/// | a [`ClientAnswer::Stream`] | [`Json`](Content::Json), [`Bytes`](Content::Bytes) |
///
/// A `stream<str>` is one of data: each item is a JSON string (§16.3), and
/// *interim* also in the answer to a client function.
///
/// [`ResultRow::Stream`]: crate::route::ResultRow::Stream
/// [`SocketPlan::incoming`]: crate::route::SocketPlan::incoming
/// [`SocketPlan::outgoing`]: crate::route::SocketPlan::outgoing
/// [`ClientAnswer::Value`]: crate::client::ClientAnswer::Value
/// [`ClientAnswer::Stream`]: crate::client::ClientAnswer::Stream
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Content {
    /// JSON, by this codec program.
    Json(CodecId),
    /// Markup.
    Html,
    /// Text.
    Text,
    /// Bytes.
    Bytes,
}

/// A method of HTTP that a route or a client function can have.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Verb {
    /// `get`.
    Get,
    /// `post`.
    Post,
    /// `put`.
    Put,
    /// `patch`.
    Patch,
    /// `delete`.
    Delete,
}

/// How far a transaction is kept apart from others.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Isolation {
    /// `.serializable`.
    Serializable,
    /// `.repeatable_read`.
    RepeatableRead,
    /// `.read_committed`.
    ReadCommitted,
}
