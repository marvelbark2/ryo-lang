//! The formatter: one canonical layout of a source file, which changes no
//! token (§29.2; task T-FE-07).
//!
//! [`format()`] gives the text of a parsed file in the layout of ruling D-78,
//! or a [`Refusal`]. [`same()`] compares two trees and names the first
//! [`Difference`] that formatting must not make. There are no options.
//!
//! What a caller does before it writes a file back is
//!
//! 1. parse it, and [`format()`] the parse;
//! 2. parse the result, which must give no error;
//! 3. call [`same()`] with both trees, and write nothing if they differ.
//!
//! The formatter is meant never to fail steps 2 and 3. They are there because
//! it writes over the only copy of somebody's work, and they check it with
//! code that shares nothing with the printer but two small tables of lists.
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
//!   after an operator of two operands, all of which join the lines;
//! - directly in the braces of arms a `.` first on its line begins an arm, so
//!   no expression there is broken but inside a bracket in it;
//! - after a comment, where the author has one: that line end was there
//!   before;
//! - in markup where the author has one, and else only in a tag, or in a hole
//!   as in any other code. Nothing is broken to make room for a text or a
//!   comment that follows it: such a line is as long as its author wrote it.
//!
//! None is made after `return`, before an opening bracket or a unary operator,
//! or inside `< >`.
//!
//! One separator says more than where an entry ends. Braces that stand where an
//! operand is expected and begin with a lone name are a record if a `,` or the
//! `}` comes next, and else a block (§3.9(1)(f)); a line end is neither. So
//!
//! - a record keeps the `,` after a first name on a line of its own, whether
//!   more entries follow or not, and drops one after its only name on one
//!   line: `{ a }`;
//! - a block of one name keeps or gets a `;` on one line, `{ a; }`, and needs
//!   none broken;
//! - the empty block is `{ ; }`, for `{}` is a record.
//!
//! After a header, after `with`, and after a name or a `)` on the same line the
//! braces are what they are whatever they hold (§3.9(1)(a), (b) and (d)), and
//! none of this applies.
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
//! ## What is allocated
//!
//! The steps, the groups and the lines that are not printed yet, in vectors
//! that are used again; the stacks of what is open; the comments between two
//! tokens, in a vector that is used again; and the text that is returned, once
//! with the length of the source, growing if the layout is longer. Nothing is
//! allocated for a token. A step takes 20 bytes, a group 100 and a line 56.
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

/// The text of `file`, whose parse is `parse`, in the canonical layout. A
/// byte order mark stays.
///
/// A file that was too long to load has an empty text, and nothing in it says
/// so but the diagnostic of [`SourceDb::load`](ryo_base::SourceDb::load): one
/// that was loaded with a diagnostic must not be written back.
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
    let text = format_root(&parse.syntax())?;
    Ok(if file.has_bom() {
        format!("\u{feff}{text}")
    } else {
        text
    })
}

/// The text of the tree of `root` in the canonical layout.
///
/// A tree does not say what the parser reported beside it, such as a token
/// that is missing, nor whether the file had a byte order mark: for a file,
/// call [`format()`].
///
/// # Errors
///
/// A tree that holds an `ERROR` node or an `ERROR_TOKEN`.
pub fn format_root(root: &SyntaxNode) -> Result<String, Refusal> {
    build::run(root).map_err(|at| Refusal::SyntaxError { at })
}
