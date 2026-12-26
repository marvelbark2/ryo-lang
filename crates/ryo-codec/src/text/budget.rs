//! How large the records of one input may be together: how many fields they
//! have, and how long the paths of these are.
//!
//! An input can open records that it says little about. Each has all its
//! fields, given or not, and one that has to be there and is not is a problem
//! with a path (§24.6(1)). In that path stands every name from the input down:
//! those of the program, and between them indices and keys that the client
//! chose, as long as it likes. So neither the number of the fields nor the
//! length of their paths is bounded by the length of the input: twenty fields
//! below an index of a megabyte are twenty megabytes of paths.
//!
//! A decoder asks a [`Budget`] before it enters a record, when nothing of the
//! record is made. It keeps the [`PathLen`] of what it is in, which is a
//! number, and no path is written for the sake of counting.
//!
//! # Cost
//!
//! A step and a record take a few additions each, however deep the record lies
//! and however many fields it has: the length of all names together is known
//! from when the program was made ready.
//!
//! # Alternatives rejected
//!
//! - **Counting a record when a problem is found in it**: whether an input is
//!   refused would hang on what else is wrong with it. For the path of an
//!   element or an entry JSON does so ([`Budget::path`]): an array has no
//!   record, so nothing else has paid for it, and counting each element that is
//!   right would cost time for a path that nobody writes.
//! - **A limit for the digits of an index, or the length of a key**: many short
//!   ones inside one another add up to the same, and a long one alone does no
//!   harm.
//! - **Sharing the paths in the `[FieldError]`**: each is a `str` of its own
//!   for the program, and whoever encodes the errors writes all of them.

use std::fmt;

use super::program::Fields;

/// How many fields the records of an input may have together (*interim*),
/// whether they were given or not. A name is enough to open a record at each
/// step of a deep value, and each costs all its fields, so without this a small
/// input could take memory a thousand times its size.
pub const MAX_FIELDS: usize = 100_000;

/// How many bytes the paths of all these fields may have together (*interim*):
/// 8 MiB.
pub const MAX_PATHS: usize = 8 << 20;

/// The length of a path in bytes, for one that is never written
/// ([`Position::path`](super::Position::path)).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PathLen {
    /// The length, or `None` for the whole of an input that has no name. An
    /// empty name is something else: a point follows it.
    len: Option<usize>,
}

impl PathLen {
    /// Of the whole of an input whose fields are not named after it.
    pub const fn whole() -> PathLen {
        PathLen { len: None }
    }

    /// Of an input that has this name.
    pub const fn named(name: &str) -> PathLen {
        PathLen {
            len: Some(name.len()),
        }
    }

    /// Of what this name leads to from here: the name of a field, the index of
    /// an element, the key of an entry.
    #[must_use]
    pub const fn step(self, name: &str) -> PathLen {
        PathLen {
            len: Some(self.before_a_name().saturating_add(name.len())),
        }
    }

    /// The bytes, 0 if there is no path.
    pub const fn bytes(self) -> usize {
        match self.len {
            Some(len) => len,
            None => 0,
        }
    }

    /// What stands before the name of a field: this path and a point.
    const fn before_a_name(self) -> usize {
        match self.len {
            Some(len) => len.saturating_add(1),
            None => 0,
        }
    }
}

/// What an input may still spend on its records (this module's notes).
#[derive(Clone, Debug)]
pub struct Budget {
    fields: usize,
    paths: usize,
}

/// What an input has too much of.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Exceeded {
    /// It has records with more than [`MAX_FIELDS`] fields.
    Fields,
    /// The paths of the fields have more than [`MAX_PATHS`] bytes.
    Paths,
}

impl fmt::Display for Exceeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Exceeded::Fields => "the records have too many fields",
            Exceeded::Paths => "the paths of the fields are too long",
        })
    }
}

impl std::error::Error for Exceeded {}

impl Default for Budget {
    fn default() -> Self {
        Budget::new()
    }
}

impl Budget {
    /// All that one input has.
    pub const fn new() -> Budget {
        Budget {
            fields: MAX_FIELDS,
            paths: MAX_PATHS,
        }
    }

    /// Pays for a record with these fields that stands at `at`: for each field
    /// and for its path.
    pub fn record(&mut self, at: PathLen, fields: &Fields) -> Result<(), Exceeded> {
        let count = fields.list.len();
        self.fields = self.fields.checked_sub(count).ok_or(Exceeded::Fields)?;
        let before = at.before_a_name().saturating_mul(count);
        self.pay(before.saturating_add(fields.names_len()))
    }

    /// Pays for one path that is of no field and may stand in a problem too:
    /// that of an element, or of a member that is not known.
    pub fn path(&mut self, at: PathLen) -> Result<(), Exceeded> {
        self.pay(at.bytes())
    }

    fn pay(&mut self, bytes: usize) -> Result<(), Exceeded> {
        self.paths = self.paths.checked_sub(bytes).ok_or(Exceeded::Paths)?;
        Ok(())
    }
}
