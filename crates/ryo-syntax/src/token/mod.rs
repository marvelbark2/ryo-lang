//! Tokens, trivia and the interface between the parser and the lexer (task
//! T-FE-01; contract).
//!
//! The lexer is pulled by the parser one token at a time
//! ([`TokenSource::next_token`]) and told, with each call, the
//! [`LexContext`] the parser is in: by §2.2 it is the parser that chooses
//! the lexer's mode.
//! The lexer keeps only the state the parser cannot give it: the stack of
//! string, tag, text and hole modes it has entered. The modal lexer itself
//! is task T-FE-02; this module fixes what it must do.
//!
//! # The protocol (normative for implementations of [`TokenSource`])
//!
//! 1. **Tiling.** The first token's gap begins at offset 0 of
//!    [`TokenSource::text`], and each token's gap begins where the previous
//!    token's text ends. `gap.end() == range.start()` always.
//! 2. **Trivia.** A gap holds only trivia ([`crate::tree::is_trivia`]):
//!    spaces, tabs, line terminators and, in code mode only, `//` comments,
//!    `///` ones included. In string, text and raw-text modes gaps are
//!    empty. The lexer never produces `NEWLINE` or `DOC`: line terminators
//!    and `///` comments stay in gaps, and the parser core decides which of
//!    them become tokens (§2.9, §2.3(2); see [`crate::parse`]).
//! 3. **End.** At the end of the text the lexer returns `EOF`, with empty
//!    text and the remaining trivia as its gap, and keeps returning it.
//! 4. **Words.** Reserved words (§2.5) are produced as their kinds
//!    everywhere. Header and body words and the built-in type words are
//!    produced as `LOWER`; the parser remaps them.
//! 5. **Contexts.** In code mode the context selects among readings that the
//!    characters alone leave open:
//!    - [`LexContext::Code`]: operators by longest match (§2.8);
//!    - [`LexContext::Operand`]: as `Code`, except that a `<` with a letter
//!      right after it is `TAG_START` and enters tag mode, and `<>` is
//!      `FRAGMENT_START` and enters text mode (§2.10, §3.9 rule 6);
//!    - [`LexContext::Type`]: as `Code`, except that a `>` never joins the
//!      character after it into a longer operator (no `>=`), so that
//!      `Map<str, int>=` splits where the type ends (§2.8(1)). Every other
//!      operator, `?` included, is read by longest match, as §2.8(1) makes
//!      no exception for it: `?.` and `??` are single tokens in a type too,
//!      so a projection after an optional label must be written with a
//!      space, `label? .{ … }`, until the specification says otherwise;
//!    - [`LexContext::Path`]: a `"` begins a `PATH` token (§2.7), whose
//!      braces are not holes; a path that breaks the form of §2.7 is still
//!      one `PATH` token, up to its closing quote (or the end of the line),
//!      carrying a [`LexError`] (item 8). Any other character is read as in
//!      `Code`.
//!
//!    In string, tag, text and raw-text modes the context is ignored.
//! 6. **Strings.** A `"…"`, `sql"…"` or `sh"…"` literal without a hole is one
//!    token (`STRING`, `SQL`, `SH`). One with holes is the token sequence
//!    `STRING_START` (or `SQL_START`, `SH_START`), then runs of
//!    `STRING_PART` and holes, then `STRING_END`; the parser builds it into a
//!    `TEMPLATE` node with a `TEMPLATE_HOLE` node per hole. A hole's `{`
//!    is an `L_BRACE` with [`TokenFlags::OPENS_HOLE`]; the lexer reads code
//!    inside it, and its matching `}` returns to the string.
//! 7. **Markup.** `TAG_START` enters tag mode: the tag name (`HTML_NAME`, or
//!    `UPPER` tokens joined by `LOWER` and `.` for a component), attributes
//!    (`ATTR_NAME`, `=`, then a hole whose `{` has `OPENS_HOLE`, a string
//!    as in item 6 or a `RAW_STRING`), with white space and line terminators as
//!    gaps. `TAG_SELF_CLOSE` leaves the element. `TAG_END` after a start tag
//!    chooses the content by the tag name alone: none for the void elements
//!    of §2.10, raw text for `script` and `style`, text otherwise; when it
//!    opens content it carries [`TokenFlags::OPENS_CONTENT`]. In text mode
//!    the lexer produces `TEXT` (with `\{` and `\}` inside it), `COMMENT`,
//!    holes, nested `TAG_START` and `FRAGMENT_START`, `END_TAG_START`, and
//!    `FRAGMENT_END`; in raw-text mode one `RAW_TEXT` and then
//!    `END_TAG_START`. An end tag (`END_TAG_START`, its name, `TAG_END`)
//!    and `FRAGMENT_END` each close the innermost open element or fragment,
//!    whatever its name; the grammar, not the lexer, reports an end tag
//!    whose name differs. The parser core keeps its bracket stack by the
//!    same rule. One end tag closes nothing: that of a void element, which
//!    opened nothing. Its `TAG_END` carries [`TokenFlags::OPENS_CONTENT`],
//!    for the content around it goes on there, in the lexer as in the
//!    core's stack. (`</br/>` ends in `/>` and closes the innermost element
//!    like any end tag that does.)
//! 8. **Errors.** Bytes that begin no token are an `ERROR_TOKEN` carrying a
//!    [`LexError`]; a malformed token (an unterminated string, a bad escape)
//!    is returned with its kind and its errors. An error inside trivia (a
//!    control character in a comment) is carried by the next token, with
//!    its own range. A carriage return not followed by a line feed is the
//!    exception, since no gap can hold one (§2.1(2) makes it no line
//!    terminator, and [`crate::tree::is_trivia`] ends a comment at it): in
//!    white space it is an `ERROR_TOKEN` of its own; in a comment the
//!    comment's trivia ends before it, and one `ERROR_TOKEN` covers it and
//!    the rest of the comment, up to (not including) the line terminator,
//!    so that the comment's tail is not read as code (§2.3(1)) and the line
//!    gets one diagnostic. A token carries every error found in it and in its gap,
//!    in text order ([`Token::errors`]), so that two bad escapes in one
//!    string are two diagnostics (§29.1(3)). The parser reports a token's
//!    errors only when it consumes the token, so a token read during a
//!    lookahead that is abandoned reports nothing. `ERROR_TOKEN`s are
//!    consumed by the parser core as soon as it reads one, in whatever
//!    context it read it, and never seen by the grammar; so whether some
//!    bytes form an `ERROR_TOKEN` must not depend on the context.
//! 9. **Rewinding.** [`TokenSource::rewind`] restores the position and all
//!    mode state of a [`TokenSource::checkpoint`]; the parser core re-reads
//!    a token in another context after rewinding, and rewinds after
//!    lookahead. The core takes a checkpoint before *every* token it reads
//!    (so that it can read that token again if the context changes), so a
//!    checkpoint is on the lexer's hot path: it must take constant time and
//!    allocate nothing, at any depth of nested modes (§1.4 allows 256). A
//!    copy of a stack of modes is not acceptable; a position and a handle
//!    to an immutable mode state are. For example, keep the modes as an
//!    arena of frames that each name their parent: entering a mode appends
//!    a frame, leaving one moves to its parent, and a checkpoint is the
//!    position and the index of the current frame.

use ryo_base::{Code, TextRange};

use crate::kinds::SyntaxKind;

/// What the parser expects at the current position, which decides how the
/// lexer reads characters that code mode leaves open (§2.2, §3.9 rule 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum LexContext {
    /// Anywhere not covered by another context.
    #[default]
    Code,
    /// In operand position: `<` may begin markup.
    Operand,
    /// While reading a type: `>` stands alone.
    Type,
    /// Where a route, client function or group expects its path string.
    Path,
}

/// Facts about a token that its kind alone does not give.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TokenFlags(u8);

impl TokenFlags {
    /// No flags.
    pub const NONE: TokenFlags = TokenFlags(0);
    /// An `L_BRACE` that opens a hole inside a string or markup.
    pub const OPENS_HOLE: TokenFlags = TokenFlags(1);
    /// A `TAG_END` after which the lexer reads content (text or raw text):
    /// that of the element the tag opens or, after the end tag of a void
    /// element, that of the element or fragment around it. Absent for a void
    /// element's start tag and for the end of any other end tag.
    pub const OPENS_CONTENT: TokenFlags = TokenFlags(2);

    /// Whether every flag of `other` is set.
    #[must_use]
    pub const fn contains(self, other: TokenFlags) -> bool {
        self.0 & other.0 == other.0
    }

    /// The flags of both.
    #[must_use]
    pub const fn union(self, other: TokenFlags) -> TokenFlags {
        TokenFlags(self.0 | other.0)
    }
}

impl std::fmt::Debug for TokenFlags {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut set = f.debug_set();
        if self.contains(TokenFlags::OPENS_HOLE) {
            set.entry(&"OPENS_HOLE");
        }
        if self.contains(TokenFlags::OPENS_CONTENT) {
            set.entry(&"OPENS_CONTENT");
        }
        set.finish()
    }
}

/// An error the lexer found, to be reported when its token is consumed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LexError {
    /// The diagnostic code (registered by the lexer's task).
    pub code: Code,
    /// Where the error is.
    pub range: TextRange,
    /// The message.
    pub message: String,
}

/// One token read by the lexer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Token {
    /// Its kind: a token kind.
    pub kind: SyntaxKind,
    /// The trivia before it; `gap.end() == range.start()`.
    pub gap: TextRange,
    /// Its text.
    pub range: TextRange,
    /// Facts its kind does not give.
    pub flags: TokenFlags,
    /// The errors found in it and in its gap, in text order; empty (and
    /// unallocated) for a well-formed token.
    pub errors: Vec<LexError>,
}

impl Token {
    /// A token with no flags and no error.
    #[must_use]
    pub fn new(kind: SyntaxKind, gap: TextRange, range: TextRange) -> Token {
        Token {
            kind,
            gap,
            range,
            flags: TokenFlags::NONE,
            errors: Vec::new(),
        }
    }

    /// The token with `error` added after its other errors.
    #[must_use]
    pub fn with_error(mut self, error: LexError) -> Token {
        self.errors.push(error);
        self
    }

    /// Whether its gap holds a line terminator, in `text`.
    #[must_use]
    pub fn line_end_in_gap(&self, text: &str) -> bool {
        text[self.gap.to_usize()].contains('\n')
    }
}

/// A lexer, as the parser core pulls tokens from it.
pub trait TokenSource {
    /// The lexer's state at a position, to come back to.
    type Checkpoint: Clone;

    /// The text being read; every range refers to it.
    fn text(&self) -> &str;

    /// Reads the next token in `ctx`, from where the last one ended.
    fn next_token(&mut self, ctx: LexContext) -> Token;

    /// The current position and mode state.
    ///
    /// The parser core calls this before every token it reads, so it must
    /// take constant time and allocate nothing, whatever the depth of the
    /// modes entered (protocol item 9).
    fn checkpoint(&self) -> Self::Checkpoint;

    /// Returns to a position and mode state taken by
    /// [`TokenSource::checkpoint`].
    fn rewind(&mut self, checkpoint: Self::Checkpoint);
}
