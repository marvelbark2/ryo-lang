//! The ways an operation of this module can fail.
//!
//! - [`TimeFault`]: a fault of §9.3 (`overflow`, `conversion`), which a
//!   native turns into an
//!   [`crate::abi::Fault`] with [`TimeFault::into_fault`].
//! - [`UnknownZone`]: a zone name the database does not have, which §26.5
//!   makes the error `Invalid` (thrown by the native that received the
//!   name) and, for a string literal, a compile error.
//! - [`ParseError`]: a text that is not the text form of the type asked
//!   for; the codecs (T-CD-02) report it in their own terms.
//! - [`PatternError`]: a `format` pattern this implementation does not
//!   accept (§26.5; see the module's design note on what is accepted).
//!
//! Every message is fixed text, so what is printed does not depend on
//! anything but the failure.

use std::fmt;

use crate::abi::{Fault, FaultKind};

/// A fault raised by time, date or duration arithmetic or construction.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum TimeFault {
    /// The result leaves the range of its type (§6.8(4)): the fault
    /// `overflow`.
    Overflow,
    /// The arguments name no such day or wall-clock moment (`make_date`,
    /// `d.at`, §26.5): the fault `conversion`.
    Conversion,
}

impl TimeFault {
    /// The fault's kind (§9.3(2)).
    pub const fn kind(self) -> FaultKind {
        match self {
            TimeFault::Overflow => FaultKind::Overflow,
            TimeFault::Conversion => FaultKind::Conversion,
        }
    }

    /// The fault's `message`.
    pub const fn message(self) -> &'static str {
        match self {
            TimeFault::Overflow => "the result is outside the range of its type",
            TimeFault::Conversion => "those numbers name no date or time of day",
        }
    }

    /// The fault a native raises for this failure.
    pub fn into_fault(self) -> Fault {
        Fault::new(self.kind(), self.message())
    }
}

impl fmt::Display for TimeFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind().name(), self.message())
    }
}

impl std::error::Error for TimeFault {}

impl From<TimeFault> for Fault {
    fn from(fault: TimeFault) -> Fault {
        fault.into_fault()
    }
}

/// A zone name missing from the bundled time-zone database (§26.5).
/// Names are matched exactly, case included.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct UnknownZone;

impl fmt::Display for UnknownZone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the time-zone database has no zone of that name")
    }
}

impl std::error::Error for UnknownZone {}

/// Why a text is not the text form of a value.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum ParseErrorKind {
    /// The text ended where more was expected.
    UnexpectedEnd,
    /// A character other than the one the form has at this place. The
    /// payload describes what was expected (fixed text).
    Expected(&'static str),
    /// A field outside its range: a month of 13, an hour of 24, a second
    /// of 60 (there are no leap seconds, §6.8(1)), an offset of 24 hours.
    FieldRange,
    /// A day that its month does not have (`2023-02-29`).
    NoSuchDay,
    /// A value beyond what its type holds (§6.8): a year outside 0001 to
    /// 9999, or an instant that an offset moves outside the range of
    /// `time`, or a duration that does not fit 64 bits.
    OutOfRange,
    /// More than six digits after the point: `time` holds microseconds.
    TooPrecise,
    /// A complete value followed by more text.
    Trailing,
    /// A duration whose digits are followed by no unit.
    NoUnit,
    /// A duration whose digits are followed by a word that is not a unit.
    UnknownUnit,
    /// A `_` that does not stand between two digits.
    MisplacedUnderscore,
}

/// A text that is not the text form of the value asked for, with the byte
/// offset at which the problem was found.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ParseError {
    /// What is wrong.
    pub kind: ParseErrorKind,
    /// The byte offset in the text.
    pub offset: usize,
}

impl ParseError {
    pub(crate) const fn new(kind: ParseErrorKind, offset: usize) -> ParseError {
        ParseError { kind, offset }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            ParseErrorKind::UnexpectedEnd => f.write_str("the text ends too early")?,
            ParseErrorKind::Expected(what) => write!(f, "expected {what}")?,
            ParseErrorKind::FieldRange => f.write_str("a field is outside its range")?,
            ParseErrorKind::NoSuchDay => f.write_str("the month has no such day")?,
            ParseErrorKind::OutOfRange => {
                f.write_str("the value is outside the range of its type")?
            }
            ParseErrorKind::TooPrecise => f.write_str("more than six digits after the point")?,
            ParseErrorKind::Trailing => f.write_str("text follows the value")?,
            ParseErrorKind::NoUnit => f.write_str("the digits are not followed by a unit")?,
            ParseErrorKind::UnknownUnit => {
                f.write_str("the word after the digits is not a unit")?
            }
            ParseErrorKind::MisplacedUnderscore => {
                f.write_str("an `_` must stand between two digits")?
            }
        }
        write!(f, " (at byte {})", self.offset)
    }
}

impl std::error::Error for ParseError {}

/// Why a `format` pattern is not accepted.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum PatternErrorKind {
    /// An ASCII letter, outside `[` and `]`, that does not begin one of
    /// the patterns of §26.5 (`YYYY`, `MMM`, `MM`, `DD`, `ddd`, `HH`,
    /// `mm`, `ss`).
    UnknownLetter(char),
    /// A `[` with no `]` after it.
    Unclosed,
    /// A `]` with no `[` before it.
    StrayClose,
    /// `HH`, `mm` or `ss` in the pattern of a `date`, which has no time
    /// of day.
    TimeOfDayInDate,
}

/// A `format` pattern that is not accepted, with the byte offset at which
/// the problem was found.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct PatternError {
    /// What is wrong.
    pub kind: PatternErrorKind,
    /// The byte offset in the pattern.
    pub offset: usize,
}

impl fmt::Display for PatternError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            PatternErrorKind::UnknownLetter(c) => write!(
                f,
                "`{c}` is not part of a pattern (quote literal text in `[` and `]`)"
            )?,
            PatternErrorKind::Unclosed => f.write_str("a `[` is not closed")?,
            PatternErrorKind::StrayClose => f.write_str("a `]` has no `[` before it")?,
            PatternErrorKind::TimeOfDayInDate => {
                f.write_str("a date has no hours, minutes or seconds")?
            }
        }
        write!(f, " (at byte {})", self.offset)
    }
}

impl std::error::Error for PatternError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faults_map_to_their_kinds() {
        assert_eq!(TimeFault::Overflow.kind(), FaultKind::Overflow);
        assert_eq!(TimeFault::Conversion.kind(), FaultKind::Conversion);
        let f: Fault = TimeFault::Overflow.into();
        assert_eq!(f.kind, FaultKind::Overflow);
        assert_eq!(
            TimeFault::Conversion.to_string(),
            "conversion: those numbers name no date or time of day"
        );
    }

    #[test]
    fn messages_name_the_offset() {
        let e = ParseError::new(ParseErrorKind::Expected("`-`"), 4);
        assert_eq!(e.to_string(), "expected `-` (at byte 4)");
        let p = PatternError {
            kind: PatternErrorKind::UnknownLetter('Q'),
            offset: 2,
        };
        assert!(p.to_string().ends_with("(at byte 2)"));
    }
}
