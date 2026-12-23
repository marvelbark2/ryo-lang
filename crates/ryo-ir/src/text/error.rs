//! Why a text is refused, and where.

use core::fmt;

use crate::image::ImageErrorKind;
use crate::lir::builder::BuildError;
use crate::lir::id::{BlockId, FuncId, Reg};

/// Why [`parse`](super::parse()) or [`assemble`](super::assemble) refuses a
/// text: the first thing that is wrong with it. A block or the owner of a
/// register can be named before it stands in the text; that there is none is
/// found when the last could have stood, and the place is where it was named.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct ParseError {
    /// The line, from 1.
    pub line: u32,
    /// The column, from 1, in characters.
    pub column: u32,
    /// What is wrong there.
    pub kind: ParseErrorKind,
}

impl ParseError {
    /// The error at a byte of the text. The line is counted here and not by
    /// the scanner, since a text has one error at most.
    pub(super) fn at(text: &str, at: usize, kind: ParseErrorKind) -> ParseError {
        let before = text.get(..at).unwrap_or(text);
        let line = before.bytes().filter(|b| *b == b'\n').count();
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        let number = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        ParseError {
            line: number(line).saturating_add(1),
            column: number(before[start..].chars().count()).saturating_add(1),
            kind,
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "line {}, column {}: {}",
            self.line, self.column, self.kind
        )
    }
}

impl std::error::Error for ParseError {}

/// What is wrong with a text.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum ParseErrorKind {
    /// The grammar has this here, and something else stands there.
    Expected(&'static str),
    /// A number that begins with a zero it does not need, or that is larger
    /// than what it is for.
    Number,
    /// A quoted text without an end on its line.
    OpenQuote,
    /// After a backslash, something that stands for no character; or a
    /// character that a quoted text has only in its escaped form.
    Escape,
    /// No instruction has this name.
    Instruction,
    /// The instruction writes another number of registers than stand before
    /// its name.
    Results,
    /// A register, an inlined call, a handler or a block that has not the
    /// next number.
    Next {
        /// Which of the four.
        what: &'static str,
        /// The next number.
        expected: u32,
    },
    /// An index that names nothing. A handler names those before it alone,
    /// and so does an inlined call.
    Index {
        /// What it should name.
        what: &'static str,
        /// The index.
        found: u32,
    },
    /// More of these than a function can have.
    TooMany(&'static str),
    /// The signature is not the one that the function was declared with.
    Signature,
    /// The function stands in the text for the second time.
    Again(FuncId),
    /// A parameter has no register, or one of another type.
    ParamRegister(Reg),
    /// The function has no block.
    NoBlock,
    /// The block has no instruction that ends it.
    NoEnd(BlockId),
    /// An instruction after the one that ends the block.
    AfterEnd,
    /// An instruction that is a site has no position.
    NoPosition,
    /// An instruction that is no site has a position, a handler or a map.
    NotASite,
    /// A map of what is read later, on a site that does not wait.
    NotWaiting,
    /// A register of a map does not come after the one before it.
    Unordered(Reg),
    /// A register in a map of owned registers is not declared owned.
    NotOwned(Reg),
    /// Code for [`assemble`](super::assemble) has a map.
    Map,
    /// In code for [`assemble`](super::assemble), the register of a parameter
    /// is not held as the parameter is passed.
    Held(Reg),
    /// What only the check of the whole function finds, which an image that
    /// is read goes through too.
    Form(ImageErrorKind),
    /// [`FuncBuilder`](crate::lir::builder::FuncBuilder) refuses the code
    /// that [`assemble`](super::assemble) gave it.
    Build(Box<BuildError>),
}

impl fmt::Display for ParseErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use ParseErrorKind as K;
        match self {
            K::Expected(what) => write!(f, "{what} is expected here"),
            K::Number => f.write_str("a number with a zero before it, or too large"),
            K::OpenQuote => f.write_str("a quoted text without an end"),
            K::Escape => f.write_str("no escaped character, or one that has to be escaped"),
            K::Instruction => f.write_str("no instruction has this name"),
            K::Results => f.write_str("the instruction does not write so many registers"),
            K::Next { what, expected } => write!(f, "the next {what} has number {expected}"),
            K::Index { what, found } => write!(f, "there is no {what} {found} here"),
            K::TooMany(what) => write!(f, "too many {what}"),
            K::Signature => f.write_str("the function is declared with another signature"),
            K::Again(id) => write!(f, "{id} stands here for the second time"),
            K::ParamRegister(r) => write!(f, "{r} is not a register for its parameter"),
            K::NoBlock => f.write_str("the function has no block"),
            K::NoEnd(b) => write!(f, "nothing ends {b}"),
            K::AfterEnd => f.write_str("the block has ended before"),
            K::NoPosition => f.write_str("a site needs a position"),
            K::NotASite => f.write_str("this instruction is no site"),
            K::NotWaiting => f.write_str("this site does not wait"),
            K::Unordered(r) => write!(f, "{r} does not come after the register before it"),
            K::NotOwned(r) => write!(f, "{r} is not owned"),
            K::Map => f.write_str("the maps are computed, not written"),
            K::Held(r) => write!(f, "{r} is not held as its parameter is passed"),
            K::Form(e) => write!(f, "{e}"),
            K::Build(e) => write!(f, "{e}"),
        }
    }
}
