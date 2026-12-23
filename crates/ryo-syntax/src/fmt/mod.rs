//! The formatter: one canonical layout of a source file, which changes no
//! token (§29.2; task T-FE-07).
//!
//! [`format()`] gives the text of a parsed file in the layout of ruling D-78,
//! which `conformance/29-tools/fmt/README.md` describes, or a [`Refusal`].
//! [`same()`] compares two trees and names the first [`Difference`] that
//! formatting must not make. There are no options.
//!
//! What a caller does before it writes a file back is
//!
//! 1. parse its [`text`](SourceFile::text), and [`format()`] the parse;
//! 2. parse the result, which must give no error;
//! 3. call [`same()`] with both trees, and write nothing if they differ.
//!
//! The formatter is meant never to fail steps 2 and 3. They are there because
//! it writes over the only copy of somebody's work, and they check it with
//! code that shares nothing with the printer but two small tables of lists.
//!
//! What it writes then is the result, after a byte order mark if the file
//! [had one](SourceFile::has_bom). The mark is no part of the text of a file,
//! so the result never holds it: it can be parsed as it is, and an edit that
//! puts it in the place of the whole text leaves the mark where it was.
//!
//! # Design note
//!
//! ## What is decided where
//!
//! The tree is walked once by [`SyntaxNode::preorder`], one item at a time,
//! and nothing recurses, for a tree can be as deep as a file is long:
//!
//! - `shapes` holds what the grammar says of single tokens: which take no
//!   space beside them, which brackets hold which kind of list, where
//!   operators and suffixes are;
//! - `build` turns the events into a flat list of steps (text, a line end
//!   that may be there, one that must) with *groups* over them, and collects
//!   what stands between two tokens until it knows what the second one is;
//! - `doc` measures each group as it ends, from the sizes of its parts, and
//!   then, in one pass from the last step to the first, what follows each on
//!   its line;
//! - `print` writes the steps. It decides each group once, when it begins:
//!   whole if its size and what follows fit in what is left of the line, else
//!   broken at all its own line ends. The groups in it are decided later, so
//!   the outermost breaks first.
//!
//! Whether a group fits is thus a comparison of numbers, and the whole takes
//! linear time.
//!
//! ## Line ends and meaning
//!
//! A line end ends a statement or is white space by what stands before and
//! after it (§2.9). The formatter makes line ends in these places only:
//!
//! - between entries: in `( )` and `[ ]` they are white space; in braces they
//!   separate, and take the place of a `;` or of a `,` between members. If the
//!   tokens beside the line end would join the lines, the separator stays
//!   before it. The question goes to [`ends_statement`](crate::parse::ends_statement),
//!   the function that the parser itself asks, and not to a second table;
//! - in expressions: before `??`, `&&`, `||`, `else`, `.`, `?.` and `.{`, or
//!   after an operator of two operands, all of which join the lines. Only a
//!   chain that no bracket separates from the braces of arms is not broken: a
//!   `.` that begins a line begins an arm there, unless an operator is before
//!   it (§2.9(2), (3));
//! - after a comment, where the author has one: that line end was there
//!   before. If it is at a place where operators or a chain can break, they
//!   are broken at each of their places;
//! - in markup where the author has one, and else only in a tag, or in a hole
//!   as in any other code. A tag or a hole is not measured with the text or the
//!   comment beside it, so a line that holds one of these can be too long.
//!
//! None is made after `return`, before an opening bracket or a unary operator,
//! or inside `< >`.
//!
//! One separator says more than where an entry ends. If nothing before a `{`
//! tells what it opens, the token after a first name can (§3.9(1)(f)): `{ a }`
//! and `{ a, b }` are records, while a `;` there, or a line end, makes a block.
//! So
//!
//! - in a broken record a `,` stands after that name, also when it is all that
//!   the record holds, and none does when that is printed on one line;
//! - a block that holds a name and no more is `{ a; }` on one line, and has no
//!   `;` when it is broken;
//! - a block that holds nothing is `{ ; }`, since `{}` is a record too.
//!
//! None of this is done to braces that a header, a `with`, or a callee before
//! them explains (§3.9(1)(a), (b) and (d)).
//!
//! ## Twice is once
//!
//! That formatting a formatted text changes nothing has one hard case. Braces
//! that the author broke stay broken, and the printer breaks braces that are
//! too wide; the second run cannot tell one from the other. So nothing around
//! a pair may be measured differently because its author broke it: such a pair
//! counts with the width it has on one line, and only what the text decides
//! (two statements, a comment, a literal of several lines) makes it count line
//! by line. Behind the last line of a literal the width on one line is not
//! enough to know: `doc` says what it keeps there.
//!
//! What stands behind such a pair is not around it. It begins behind the
//! closing `}`, further to the left, and is broken only if it does not fit
//! there. A call that ends with a pair of that sort is therefore asked one
//! question more before it stays closed around it (`Printer::stays_closed`):
//! whether that pair is whole if the call is broken instead. Neither answer may
//! leave it broken for its width in an open call, for the call would be closed
//! around it by the next run.
//!
//! The parameters of a function are measured with its whole return type, so
//! that they are broken and not the braces of the type. But braces there may be
//! broken already, or be too wide in either place. Those two must give the same,
//! since the second becomes the first: only the part of the type before its
//! first bracket counts for the parameters then (`Printer::has_room_for_type`).
//!
//! ## What is allocated
//!
//! The steps, the groups and the lines that are not printed yet, in vectors
//! that are used again; the stacks of what is open; the comments between two
//! tokens, in a vector that is used again; and the text that is returned, once
//! with the length of the source, growing if the layout is longer. Nothing is
//! allocated for a token. A step takes 20 bytes, a group 112 and a line 56.
//!
//! What was read is printed before each item, and in an item before each entry
//! of a pair that is broken whatever follows, if so is all that is around it.
//! So a body or a list of any length needs the memory of one entry. One long
//! expression, or a pair in operators or at the end of a call, is printed as a
//! whole when it ends.
//!
//! ## Rejected
//!
//! - **A tree of documents** (Wadler, Prettier: concatenations, groups and
//!   nests as nodes). It allocates a node or more for each token, and every
//!   pass over it recurses or keeps a stack beside it. The flat list with
//!   sizes says the same with neither.
//! - **Trying a layout and going back** when a line gets too long, or trying
//!   several and keeping the best. Nested calls, each with a last argument
//!   that may stay open, make that quadratic or worse.
//! - **Looking ahead while printing** until the line is full, instead of
//!   measuring first. It is linear too, but each question needs a scan with
//!   the state of all open groups; comparing sizes answers it, and lets the
//!   questions of rule 6 be asked at no cost.
//! - **Working on the text, line by line**, as the formatter of 0.1 did: it
//!   sees no difference between a brace of a hole, a block and a string.
//! - **Printing through the typed accessors** ([`crate::ast`]), one function
//!   for each production. An accessor skips what it does not know, so a token
//!   it has no field for would be lost without a trace; and it recurses. The
//!   walk sees every token, and prints one it has no rule for with a space
//!   on either side.
//! - **Checking the result inside [`format()`]**. It would have to parse, and
//!   the caller that writes the file has to look at the diagnostics of that
//!   parse anyway.
//! - **Formatting the parts of a file that have no error.** What an error
//!   covers is a guess of the recovery, and a layout made from a guess can
//!   join lines that the author must still read apart.

mod build;
mod doc;
mod print;
mod same;
mod shapes;

use std::fmt;

use ryo_base::{SourceFile, TextRange};

pub use same::{Difference, DifferenceKind, same};

use crate::parse::Parse;
use crate::tree::SyntaxNode;

/// Why a file is not formatted. Nothing may be written back then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// The file was not valid UTF-8: its text is not all that it holds.
    InvalidUtf8,
    /// It has a syntax error, the first of them here.
    SyntaxError {
        /// Where the error is, in the text of the file.
        at: TextRange,
    },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::InvalidUtf8 => f.write_str("the file is not valid UTF-8"),
            Refusal::SyntaxError { at } => {
                write!(f, "the file has a syntax error at byte {}", at.start())
            }
        }
    }
}

impl std::error::Error for Refusal {}

/// The text of `file`, whose parse is `parse`, in the canonical layout.
///
/// Like [`SourceFile::text`] it is without the byte order mark that the file
/// may begin with. The mark stays: who writes the file writes it first.
///
/// Of a file that exceeds the greatest length [`SourceDb::load`] keeps no text
/// and reports a diagnostic. An empty text is formatted as any other, so a file
/// that was loaded with a diagnostic must not be written back.
///
/// [`SourceDb::load`]: ryo_base::SourceDb::load
///
/// # Errors
///
/// A file that was not valid UTF-8, or whose parse has an error.
///
/// # Panics
///
/// If `parse` is of another text: what is returned is meant to be written
/// over the file.
pub fn format(file: &SourceFile, parse: &Parse) -> Result<String, Refusal> {
    if file.had_invalid_utf8() {
        return Err(Refusal::InvalidUtf8);
    }
    assert!(
        parse.tree.text() == file.text(),
        "the parse is of another text than the file"
    );
    let errors = parse.diagnostics.iter().filter(|d| d.is_error());
    if let Some(at) = errors.map(|d| d.span().range).min_by_key(|r| r.start()) {
        return Err(Refusal::SyntaxError { at });
    }
    format_root(&parse.syntax())
}

/// The text of the tree of `root` in the canonical layout.
///
/// A tree does not say what the parser reported beside it, such as a token
/// that is missing, nor whether the file was valid UTF-8: for a file, call
/// [`format()`].
///
/// # Errors
///
/// A tree that holds an `ERROR` node or an `ERROR_TOKEN`.
pub fn format_root(root: &SyntaxNode) -> Result<String, Refusal> {
    build::run(root).map_err(|at| Refusal::SyntaxError { at })
}
