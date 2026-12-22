//! [`CollError`]: why an operation on a list, a map or a range did not give
//! a value.

use std::borrow::Cow;
use std::fmt;

use super::RangeEnd;
use crate::abi::{Fault, FaultKind, WriteError};
use crate::cmp::CmpError;
use crate::rc::{CopyError, UpdateError};

/// Why an operation of [`crate::coll`] did not give a value.
///
/// [`CollError::Index`], [`CollError::Range`] and [`CollError::TooLong`]
/// are faults that a program can cause. Every other case is a defect of the
/// caller, which static types should have ruled out, and is the fault
/// `internal`. An operation that returns an error has changed nothing that
/// a program can see, and has dropped the values it was given.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum CollError {
    /// The fault `index`: a list has no element, or for an insertion no
    /// place, with this index (§7.4(3), §7.6(4), Annex B.1).
    Index {
        /// The index asked for.
        index: i64,
        /// The number of elements.
        len: usize,
    },
    /// The fault `index`: a range of a list that breaks the rule of
    /// §7.6(4).
    Range {
        /// Where the range starts.
        from: i64,
        /// Its end, as written.
        to: i64,
        /// Whether the end belongs to the range.
        end: RangeEnd,
        /// The number of elements.
        len: usize,
    },
    /// The fault `overflow`: the result would have more elements or entries
    /// than this implementation holds (§1.4). Refused before its memory is
    /// taken.
    TooLong,
    /// A key given to an [`super::AscendingBuilder`] that does not come
    /// after the one before it.
    NotAscending,
    /// A map descriptor without the hooks [`super::MAP_HOOKS`].
    NoHooks,
    /// The place to change holds `null`.
    Null,
    /// A value that does not fit its place, or an object that is not a list
    /// or not a map.
    Write(WriteError),
    /// A value that could not be copied, or one of another descriptor table.
    Copy(CopyError),
    /// Two values that could not be compared.
    Compare(CmpError),
}

impl CollError {
    /// The fault's kind, which gives its `name` (§9.3).
    pub const fn kind(&self) -> FaultKind {
        match self {
            CollError::Index { .. } | CollError::Range { .. } => FaultKind::Index,
            CollError::TooLong => FaultKind::Overflow,
            CollError::NotAscending
            | CollError::NoHooks
            | CollError::Null
            | CollError::Write(_)
            | CollError::Copy(_)
            | CollError::Compare(_) => FaultKind::Internal,
        }
    }

    /// The [`Fault`] a native reports, with the numbers in its message.
    pub fn fault(&self) -> Fault {
        Fault::new(self.kind(), self.message())
    }

    fn message(&self) -> Cow<'static, str> {
        match self {
            CollError::Index { index, len } => {
                format!("index {index} is out of range for {len} elements").into()
            }
            CollError::Range { from, to, end, len } => {
                format!("the range {from}{end}{to} is out of range for {len} elements").into()
            }
            CollError::TooLong => {
                "the result has more elements than a list or a map can hold".into()
            }
            CollError::NotAscending => "a key that does not come after the one before it".into(),
            CollError::NoHooks => "a map descriptor without the hooks of maps".into(),
            CollError::Null => "the place holds null".into(),
            CollError::Write(e) => e.to_string().into(),
            CollError::Copy(e) => e.to_string().into(),
            CollError::Compare(e) => e.to_string().into(),
        }
    }
}

impl From<CollError> for Fault {
    fn from(e: CollError) -> Fault {
        e.fault()
    }
}

impl From<&CollError> for Fault {
    fn from(e: &CollError) -> Fault {
        e.fault()
    }
}

impl From<WriteError> for CollError {
    fn from(e: WriteError) -> CollError {
        match e {
            WriteError::TooLong => CollError::TooLong,
            e => CollError::Write(e),
        }
    }
}

impl From<CopyError> for CollError {
    fn from(e: CopyError) -> CollError {
        match e {
            CopyError::TooLong => CollError::TooLong,
            e => CollError::Copy(e),
        }
    }
}

impl From<CmpError> for CollError {
    fn from(e: CmpError) -> CollError {
        CollError::Compare(e)
    }
}

impl From<UpdateError> for CollError {
    fn from(e: UpdateError) -> CollError {
        match e {
            UpdateError::Index { index, len } => CollError::Index {
                // A list index that was a `usize` within reach of a list
                // fits; a larger one is out of range all the same.
                index: i64::try_from(index).unwrap_or(i64::MAX),
                len,
            },
            UpdateError::Null => CollError::Null,
            UpdateError::Write(e) => e.into(),
            UpdateError::Copy(e) => e.into(),
        }
    }
}

impl fmt::Display for CollError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind().name(), self.message())
    }
}

impl std::error::Error for CollError {}
