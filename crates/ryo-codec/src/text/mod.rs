//! From text to checked values: what the decoders of paths, query strings,
//! forms, the environment and JSON have in common (§12.2, §15.4, §24.2,
//! §24.6; task T-CD-02).
//!
//! The text forms themselves are in [`ryo_rt::text::form`], where native code
//! reaches them. Here is what stands around them:
//!
//! | For | Use |
//! |---|---|
//! | Percent coding, both ways | [`percent`] |
//! | A segment of a request's path | [`segment::decode`] |
//! | `Path` and `Url` | [`location`] |
//! | A codec program made ready, and what it takes from its image | [`Program`], [`Image`] |
//! | One text read as one value: a path parameter, a key, a variable | [`read()`] |
//! | The refinements of a value | [`check()`] |
//! | What is wrong, and in which order it is told | [`Problems`], [`Position`] |
//! | How much an input may open | [`Budget`], [`PathLen`] |
//! | Records, their defaults and their invariants | [`Draft`] |
//!
//! Nothing here throws, and nothing answers a request. A reader gives values,
//! problems and faults, and each caller makes of them what fits its place.
//!
//! # Two steps
//!
//! Reading runs no Ryo code: values are read and checked, and problems are
//! put into one [`Findings`] for all inputs of a request. Only then does
//! [`Draft::finish`] make the records of each input, with the defaults and
//! the invariants that are Ryo code. So everything that is wrong is known
//! before the first line of the program runs, and is told together.
//!
//! # For the decoder of JSON
//!
//! [`check()`], [`Problems`], [`Position`], [`Budget`] and [`Draft`] know nothing
//! of forms.
//! Members of an object can be read in any order: a position orders the
//! problems, and a record's parts are named in the order of the declaration
//! when the record is complete. The keys of a map are in the paths of all that
//! lies below them, as the indices of a form are, so a [`Budget`] is asked
//! before each record.
//!
//! # Alternatives rejected
//!
//! - **One decoder that is generic over its source**: a form is a bag of
//!   paths and a JSON body a tree that arrives in one pass. What they share is
//!   what happens to a value once it is found, and that is here.
//! - **A result type of our own for each failure of a request**: the pipeline
//!   knows what is `NotFound` and what `BadRequest`, and the same text read
//!   for the environment is neither.

#![warn(missing_docs)]

mod budget;
mod check;
mod draft;
pub mod location;
pub mod percent;
mod position;
mod problems;
mod program;
mod read;
pub mod segment;

pub use budget::{Budget, Exceeded, MAX_FIELDS, MAX_PATHS, PathLen};
pub use check::{Failed, Subject, check};
pub use draft::{Draft, Finished, Next, PartId, Pending, Step};
pub use position::Position;
pub use problems::{Code, Detail, Expected, Problem, Problems, Unit};
pub use program::{
    Condition, Field, Fields, FieldsId, Image, Limited, Node, NodeId, Presence, Program, Shape,
    Test,
};
pub use read::{Findings, ReadId, read};

pub(crate) use position::index_order;
pub(crate) use program::expected;
pub(crate) use read::{Leaf, leaf};
