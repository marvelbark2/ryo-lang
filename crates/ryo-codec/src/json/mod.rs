//! JSON: values from it and to it by codec programs, and the type `json`
//! (§24.3, §24.4, §26.7; task T-CD-01).
//!
//! | For | Use |
//! |---|---|
//! | A value of a declared type, from bytes | [`read()`], then [`Draft::finish`] |
//! | Whatever a text holds, as a `json` | [`read_value`] |
//! | The bytes of a value | [`write()`] |
//! | The body of a response that tells of an error | [`write_error`] |
//! | The error that a program catches when an input was wrong | [`invalid`] |
//! | What the image has to have for all of this | [`Programs`], [`Lend`], [`ImagePrograms`] |
//! | The functions of the type `json` itself | [`JSON_HOOKS`], [`natives`] |
//!
//! # What is well formed
//!
//! The grammar is that of RFC 8259, without any of the liberties that other
//! readers take. Two texts are refused that the grammar alone would let pass:
//! one that begins with a byte order mark, and one with half of a surrogate
//! pair in an escape, which stands for no character (both *interim*). A text
//! that is refused is a [`NotJson`], and nothing is said of its values, however
//! many problems were met before. Who called decides what to make of it.
//!
//! # What is read
//!
//! A number is what is written, not what it is worth: `4.0` is no `int`, and
//! `0.250` has three digits after its point. *Interim* readings, where the
//! specification says nothing or can be read in two ways:
//!
//! - A number too large for its type is `range`, for a `float` too. A `float`
//!   too small for any other is zero.
//! - A field that may both be absent and be `null` is absent if no member
//!   gives it.
//! - Of a member that comes more than once the first counts, and one problem
//!   is told. A repeated key of a map is told at the entry that has it first.
//!   A member that no field has is told once as `unknown`, not as repeated,
//!   and does nothing at all where unknown ones are let pass.
//! - The key of a map is told of at its entry, by its text, however wrong.
//! - If the case of an enum is missing or is none, that is all that is told of
//!   the value, but for a second member that names one.
//! - The length of a list or a map is checked also if something in it is wrong.
//! - A null for a `json` is a value of that type, and one for a `json?` is the
//!   `null` of the language.
//! - A path is counted ([`Budget`]) for each record that is entered, and else
//!   only for what has a problem or is an `id`. More than the budget has is a
//!   [`NotJson`] of its own. Rows, the arguments of jobs and topics are not
//!   counted: the program wrote them.
//!
//! # What is written
//!
//! What comes out can be read again as the same value, with these exceptions:
//!
//! - `-0.0` comes back as `0.0`.
//! - A `json?` that holds the null of JSON comes back as the `null` of the
//!   language, whose form is the same.
//! - A field that is absent takes its default, if whoever reads knows it by a
//!   type that has one.
//! - A `secret` is written into its row only, and `html` and errors are never
//!   read.
//! - What is deeper than 64 levels is written, and is refused when it is read.
//!
//! A `json` keeps each number as it was written, and is equal to another by the
//! values of the numbers (`value.rs` has its layout).
//!
//! # Limits and cost
//!
//! 64 arrays and objects may lie in one another, parts that nobody asked for
//! included. Reading takes O(n log n) for n bytes: names are looked up in the
//! program by halves, and repeated ones are found in order (`names.rs`), so
//! nobody can choose names that collide. Nothing recurses, on the way in or on
//! the way out: a `json` that the program made can be deeper than any stack.
//! Members that come in the order of the declaration, without blanks between
//! them, as a program writes them, are matched without a search.
//!
//! Reading allocates the parts of the draft, then the values; a list of the
//! records and arrays that are open; a copy of a string that has an escape; the
//! names of a map's entries. Writing allocates nothing for a record whose
//! fields are scalars and texts, beside the buffer that it appends to: it makes
//! a text for each `bytes`, an array for the records in one another, and one
//! future for each time that a hook waits.
//!
//! # Alternatives rejected
//!
//! - **Any text to a tree first, and from the tree to the type**: the tree is
//!   most of the work, and gone at once. It would also have to keep for each
//!   number how it was written.
//! - **A general library for JSON**: each that is fast enough accepts more
//!   than is accepted here, or reads a number as what it is worth, and none
//!   says of every problem where it is. Behind an adapter that puts this
//!   right, little of its speed is left.
//! - **Code made for each type**, in place of one walk over its program: twice
//!   as fast perhaps, but it would be compiled with every program of a user,
//!   and stand beside this one for the types that are known only while it runs.
//! - **To refuse an input at the first thing that does not fit**: a form with
//!   five mistakes would take five attempts.
//! - **To look for each field in turn**, by going over the object again: an
//!   object of n members and a type of n fields would be n² steps.
//!
//! [`Draft::finish`]: crate::text::Draft::finish
//! [`Budget`]: crate::text::Budget

#![warn(missing_docs)]

mod canon;
mod names;
pub mod natives;
mod number;
mod read;
mod scan;
mod value;
mod way;
mod write;

use std::borrow::Cow;
use std::fmt;
use std::rc::Rc;

use ryo_rt::abi::{Fault, FaultKind, NativeCx, NewObj, Owned, WriteError};
use ryo_rt::desc::{Direction, TypeDesc};

use crate::text::{Exceeded, Image, Problems, Program};

pub use read::{read, read_value};
pub use value::JSON_HOOKS;
pub use write::{write, write_error};

/// The image that runs, as this module needs it: also the way from a type to
/// its program.
pub trait Programs<'r>: Image<'r> {
    /// How values of the type `desc` are read from JSON or written to it.
    /// `None` if the image has no such program, which is a fault for whoever
    /// asked.
    fn program(&self, desc: &'r TypeDesc, direction: Direction) -> Option<&'r Program>;

    /// The type of the error `Invalid` of the standard library.
    fn invalid(&self) -> Option<&'r TypeDesc>;
}

/// Where a native finds the [`Programs`] of its image.
///
/// A draft and whatever waits hold programs for as long as the region lives.
/// What a context lends lives only as long as that borrow, so it gives this,
/// and this gives the programs.
pub trait Lend {
    /// The programs, for the region of `cx`.
    fn lend<'r>(&self, cx: &mut NativeCx<'_, 'r>) -> Result<Rc<dyn Programs<'r> + 'r>, Fault>;
}

/// The service of a turn by which `to_json`, `decode` and `parse_json` reach
/// the image ([`ryo_rt::abi::Host::service`]).
#[derive(Clone)]
pub struct ImagePrograms(pub Rc<dyn Lend>);

impl fmt::Debug for ImagePrograms {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ImagePrograms(..)")
    }
}

/// Why an input was not read at all.
#[derive(Debug)]
pub enum Refused {
    /// The text is at fault.
    NotJson(NotJson),
    /// Something in the program or its image is.
    Fault(Fault),
}

impl From<NotJson> for Refused {
    fn from(reason: NotJson) -> Refused {
        Refused::NotJson(reason)
    }
}

impl From<Fault> for Refused {
    fn from(fault: Fault) -> Refused {
        Refused::Fault(fault)
    }
}

/// What is wrong with a text as a whole. It says nothing of what the text
/// holds, so it may be sent and logged.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum NotJson {
    /// It does not follow the grammar, or is not UTF-8.
    Malformed,
    /// More than 64 arrays and objects lie in one another.
    TooDeep,
    /// Its records have more fields together than an input may have
    /// ([`MAX_FIELDS`](crate::text::MAX_FIELDS)).
    TooManyFields,
    /// The paths of what is in it are too long together
    /// ([`MAX_PATHS`](crate::text::MAX_PATHS)).
    PathsTooLong,
}

impl fmt::Display for NotJson {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            NotJson::Malformed => "This is not well-formed JSON.",
            NotJson::TooDeep => "This JSON is nested too deeply.",
            NotJson::TooManyFields => "This JSON opens too many records.",
            NotJson::PathsTooLong => "The names in this JSON are too long.",
        })
    }
}

impl std::error::Error for NotJson {}

impl From<Exceeded> for NotJson {
    fn from(exceeded: Exceeded) -> NotJson {
        match exceeded {
            Exceeded::Fields => NotJson::TooManyFields,
            Exceeded::Paths => NotJson::PathsTooLong,
        }
    }
}

/// An `Invalid` that has these problems as its `errors`, in their order.
///
/// The fault `internal` if the image has no such type, or another one than the
/// standard library declares.
pub fn invalid<'r>(
    cx: &mut NativeCx<'_, 'r>,
    programs: &dyn Programs<'r>,
    problems: &mut Problems<'r>,
) -> Result<Owned<'r>, Fault> {
    let refused = |e: WriteError| internal(e.to_string());
    let desc = programs
        .invalid()
        .ok_or_else(|| internal("the image has no type `Invalid`"))?;
    let unfit = || internal(format!("`{}` has no list `errors` alone", desc.name()));
    if desc.error().is_none() || desc.field_decls().len() != 1 {
        return Err(unfit());
    }
    let place = desc.field_index("errors").ok_or_else(unfit)?;
    let list = cx.descs().get(desc.field_decls()[place].ty.desc);
    let errors = problems.field_errors(cx, list.ok_or_else(unfit)?)?;
    let mut out = NewObj::fields(cx, desc).map_err(refused)?;
    out.set(place, errors).map_err(refused)?;
    out.finish().map_err(refused)
}

fn internal(message: impl Into<Cow<'static, str>>) -> Fault {
    Fault::new(FaultKind::Internal, message)
}
