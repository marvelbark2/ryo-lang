//! The modal lexer (task T-FE-02): §2.1 to §2.8 and §2.10.
//!
//! [`Lexer`] implements [`TokenSource`], whose protocol
//! ([`crate::token`], items 1 to 9) says what a lexer returns; this note
//! says how it does so, what it leaves to the grammar, and the readings it
//! takes where the specification or the protocol leaves one open. The
//! functions beside it ([`string_value`] and the others) turn the text of a
//! token into its value, for the checker and the formatter.
//!
//! # Design note
//!
//! ## Modes
//!
//! The mode decides which function reads the next token:
//!
//! | Mode | Where | Reads |
//! |---|---|---|
//! | `Code`, `Hole` | outside and inside a hole | §2.3 to §2.8, in the caller's [`LexContext`] |
//! | `Template` | between the quotes of a literal with holes | `STRING_PART`, holes, `STRING_END` |
//! | `TagName`, `TagDot` | after `<` or `</` | the name of a tag, part by part |
//! | `Attributes` | in a tag after its name | names, `=`, values, the tag's end |
//! | `Text` | in an element or a fragment | `TEXT`, `COMMENT`, holes, tags |
//! | `RawText` | in `script` and `style` | `RAW_TEXT`, then the end tag |
//!
//! Raw strings, `re`, `cron`, paths and literals without a hole are one
//! token each and need no mode. Which kind a literal is depends on whether
//! it has a hole, so the text up to the first hole is read twice, once to
//! find the hole and once as a `STRING_PART`; no byte is read more often.
//!
//! ## The mode state
//!
//! The state is 16 bytes: the position, the mode, the number of braces open
//! in the innermost hole, and the number of the innermost *frame*. A frame,
//! also 16 bytes, stands for one open string, element, fragment or hole. It
//! records where that opened and the state to return to when it closes, and
//! never changes. A [`Checkpoint`] is a copy of the state: constant time,
//! no allocation, at any depth. The tags and the content of one element
//! share its frame (the mode alone changes between them), and the braces of
//! code are counted, not kept, so code outside strings and markup makes no
//! frame at all.
//!
//! **Invariant: no two frames held are equal.** A frame is a function of
//! the state in which its opener was read and of the opener's offset. So a
//! token read again from one checkpoint in one context finds the frame it
//! made the first time, and adds nothing, however often it is read. Another
//! context can add a frame, once. What is held is thus bounded by the
//! openers the caller has read in different states, not by the number of
//! times it went back. Frames stay until the lexer is dropped, which is why
//! checkpoints stay valid in any order.
//!
//! A frame opened past every frame before it, which is all of them in a
//! text read straight on, is appended. After going back it is looked up by
//! its offset, in logarithmic time. Nothing recurses and there is no limit
//! on nesting: [`crate::parse::Parser::enter`] is where §1.4 is applied.
//!
//! ## What is reported here, and what is left to the grammar
//!
//! An error of §2 that the characters alone decide is reported here, with a
//! `LEX` code (`crates/ryo-base/codes/lex.toml`), and nowhere else.
//!
//! **A string that the file ends in is reported here**: on its token when it
//! has no hole, else on the `EOF` read inside it. So a grammar in a string
//! with holes must not expect its `STRING_END` at `EOF`, which would report
//! the same mistake twice; it completes the node as it is. An empty hole of a
//! string is reported here too, on its `}`; the grammar must not ask for an
//! expression there again. Nor in a hole that holds only an `ERROR_TOKEN`
//! (`"{$}"`): the token carries the error, and `}` has none.
//!
//! The rest is left to the grammar, which sees it as tokens in the wrong
//! place. Of names and words:
//!
//! - a reserved word where a name is expected (§2.5(1)): it is its own kind
//!   everywhere;
//! - the position of a header or body word (§2.5(2), (3)), and `cached` and
//!   `state` in the positions they are reserved in;
//! - `_` where a name is expected (§2.4(1)): it is `UNDERSCORE`;
//! - casing (§2.4(3)): a `LOWER` where a type is named, an `UPPER` where a
//!   value is;
//! - a reserved word or `_` that touches a double quote, and any word that
//!   touches a single quote (§2.7): they are read as a word and a string.
//!   Only a name directly before a double quote is an error here.
//!
//! Of operators:
//!
//! - white space inside `.{` or `?.` (§2.8(2)): they are read as `DOT` and
//!   `L_BRACE`, and as `QUESTION` and `DOT`. The gap between the two tells
//!   this mistake from others;
//! - a `<` where an operand is expected that begins no markup (§2.10): it is
//!   `LT`.
//!
//! Of markup:
//!
//! - a hole, a tag, an element or a fragment that the file ends in;
//! - an end tag whose name differs from the start tag's (§3.7(2)), and an
//!   end tag with none (`</ >`);
//! - the end tag of a void element (§2.10, [`is_void_element`]). It closes
//!   the innermost open element like any other (protocol item 7), so in
//!   `<p>a<br></br>b</p>` it is `p` that `</br>` closes, and `b` is code;
//! - an empty hole, `{}`, in text or as a value;
//! - a dotted name that does not end in an `UPPER`, one that ends in its dot
//!   (`<a.>`) included;
//! - a tag's tokens in the wrong order: `= =`, a value without a name, a
//!   name with `=` and no value, an attribute in an end tag, and an end tag
//!   that ends in `/>`.
//!
//! The range of a number (§2.6(1), (2)) is the checker's.
//!
//! ## Malformed text
//!
//! - A run shaped like a name that is none is one `ERROR_TOKEN`; any other
//!   character that begins no token is one by itself, so that what follows
//!   it is still read.
//! - A malformed number is one token over its whole run, of the kind of the
//!   longest number it begins with. A number with an exponent and no `f`
//!   takes the sign and the digits into its run, so that `1e+5` is one
//!   mistake and not a sum.
//! - A malformed name in a tag keeps its kind when it begins as one, so
//!   that the grammar still finds the element.
//! - A literal, a comment or a path that is not closed ends with the file
//!   (a path, with its line). The error is at its opening, where the
//!   mistake is; only a string with holes has it at the end of the file,
//!   with the line of its opening in the message, since its opening is a
//!   token of its own, read before.
//! - A path that is closed has one error for each segment that breaks its
//!   form, at the first place that does; slashes in a row are one mistake.
//!   The form of one that is not closed is not looked at, since where it was
//!   to end is not known.
//! - A message repeats no more than the first 40 characters of a run.
//! - A name directly before a double quote that is no literal's tag is an
//!   `ERROR_TOKEN`, and the literal is read alone; a word of §2.5 there
//!   stays a `LOWER` with an error, since the grammar needs it to know
//!   what the line declares. A reserved word and `_` are not names, so
//!   neither is an error there.
//!
//! ## Readings
//!
//! Where §2 can be read in two ways the literal one is taken. The first
//! `</script` or `</style` ends the body of either element. In an `re`
//! literal `\"` never ends the literal, whatever is before it, and in text
//! `\{` is a brace likewise. The line and indentation rules apply to the
//! two kinds of string and to `sql` and `sh`, not to `re` and `cron`. An
//! element's name is compared with the names of §2.10 without regard to
//! case, as a browser does: read otherwise, the body of `<sCRIPT>` would be
//! markup here and a script there.
//!
//! ## Cost
//!
//! A token costs one pass over its bytes, through tables of 256 classes.
//! Reading a well-formed token allocates nothing but, now and then, room
//! for more frames. Errors allocate (their list and their messages), as do
//! the values that differ from the text they come from. The `lex` bench
//! fails below 150 MiB/s.
//!
//! ## Rejected
//!
//! - **A stack of modes, copied by a checkpoint.** The protocol rules it
//!   out: the core takes a checkpoint before every token.
//! - **Frames shared by reference counts.** A checkpoint would touch a
//!   counter, and dropping the last handle of a deep chain recurses or
//!   needs a loop of its own; an arena has neither problem.
//! - **Truncating the frames on going back.** It bounds the memory more
//!   simply, but only if checkpoints are used last in, first out. The
//!   protocol does not say so, and a checkpoint used out of order would
//!   silently name another frame.
//! - **Appending without looking frames up.** Simplest, but a caller that
//!   goes back often holds a frame for every read, without bound.
//! - **A map of all frames.** One lookup for every opener, where a text
//!   read straight on needs none.
//! - **A frame for each brace of code.** The count in the state says the
//!   same, and program code would pay for strings it does not hold.
//! - **Values computed while lexing.** Most tokens are read for the tree,
//!   which keeps the text; the value is wanted once, later, and would need
//!   an allocation or a side table in the hot path.
//! - **A regular-expression or table-generated lexer.** Modes entered by
//!   the caller's context and closed by counted braces need code around it
//!   anyway, and it gives poorer errors.

mod bytes;
mod code;
mod errors;
mod markup;
mod modes;
mod strings;
mod value;

use ryo_base::TextRange;

use crate::kinds::SyntaxKind;
use crate::token::{LexContext, Token, TokenSource};
use modes::{Frames, Mode, State};

pub use markup::{is_raw_text_element, is_void_element};
pub use value::{
    StringPiece, TextSpace, cron_value, keeps_space, raw_string_value, regex_value, string_value,
    template_value, text_value,
};

/// The modal lexer: reads the tokens of one text, in the context its caller
/// gives with each call (see the module's documentation).
#[derive(Clone, Debug)]
pub struct Lexer<'a> {
    text: &'a str,
    state: State,
    frames: Frames,
    /// The string that the file was last found to end in: the offset of its
    /// opening, and its line. It is a function of the text, not a state, so
    /// no checkpoint holds it.
    unclosed: Option<(u32, usize)>,
}

/// A position and mode state of a [`Lexer`], to come back to.
///
/// It is 16 bytes, copied; it stays valid as long as its lexer, however
/// often and in whatever order the lexer goes back to it and to others. It
/// means nothing to another lexer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checkpoint(State);

impl<'a> Lexer<'a> {
    /// A lexer at the start of `text`: the text of a source file as
    /// [`ryo_base::SourceDb::load`] gives it, valid UTF-8 without its byte
    /// order mark.
    ///
    /// # Panics
    ///
    /// If `text` is longer than [`ryo_base::MAX_FILE_LEN`], which no file of
    /// a source database is.
    #[must_use]
    pub fn new(text: &'a str) -> Lexer<'a> {
        assert!(
            u32::try_from(text.len()).is_ok(),
            "a source text is at most 4 GiB - 1 bytes long"
        );
        Lexer {
            text,
            state: State::START,
            frames: Frames::default(),
            unclosed: None,
        }
    }

    /// The bytes the lexer holds on the heap: its mode state, one frame of
    /// 16 bytes for each string with holes, element, fragment and hole read
    /// so far. Reading a token again adds nothing (see the module's
    /// documentation, "The mode state").
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        self.frames.heap_bytes()
    }

    /// The token `start..end` after the gap that begins at `gap`; the next
    /// token begins at `end`.
    #[inline]
    fn token(&mut self, kind: SyntaxKind, gap: u32, start: usize, end: usize) -> Token {
        let (start, end) = (start as u32, end as u32);
        self.state.pos = end;
        Token::new(kind, TextRange::new(gap, start), TextRange::new(start, end))
    }
}

impl TokenSource for Lexer<'_> {
    type Checkpoint = Checkpoint;

    fn text(&self) -> &str {
        self.text
    }

    #[inline]
    fn next_token(&mut self, ctx: LexContext) -> Token {
        match self.state.mode {
            Mode::Code | Mode::Hole => self.code(ctx),
            Mode::Template => self.template(),
            Mode::TagName { end, dotted } => self.tag_name(end, dotted),
            Mode::TagDot { end } => self.tag_dot(end),
            Mode::Attributes(content) => self.attributes(content),
            Mode::Text => self.markup_text(),
            Mode::RawText => self.raw_text(),
        }
    }

    #[inline]
    fn checkpoint(&self) -> Checkpoint {
        Checkpoint(self.state)
    }

    #[inline]
    fn rewind(&mut self, checkpoint: Checkpoint) {
        self.state = checkpoint.0;
    }
}
