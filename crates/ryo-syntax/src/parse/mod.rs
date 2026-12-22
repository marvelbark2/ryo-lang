//! The parser core: token cursor, markers, events and recovery (task
//! T-FE-01; contract). The grammar is in the child modules, owned by the
//! tasks named in their own files.
//!
//! The grammar functions drive a [`Parser`]: they look at the current token
//! ([`Parser::current`], [`Parser::at`]), consume it ([`Parser::bump`],
//! [`Parser::eat`], [`Parser::expect`]), open nodes with [`Parser::start`]
//! and close them with [`Marker::complete`]. Nodes and tokens are recorded as
//! events, which the core builds into a [`GreenTree`] as they settle (see
//! below) and [`Parser::finish`] completes. A completed node can be wrapped
//! in a new parent after the fact with [`CompletedMarker::precede`], which
//! is how left-nested binary nodes and postfix chains are built without
//! backtracking.
//!
//! # Where statements end (§2.9): the split
//!
//! The lexer reports line terminators only as trivia. The parser core, not
//! the grammar and not the lexer, decides which line terminator is a
//! `NEWLINE` token, when it reads the next token *B*: the decision is the
//! pure function [`ends_statement`] of the innermost open bracket, the token
//! *A* consumed last (with the context it was read in, so that a `>` read as
//! a type's closing bracket is not taken for the comparison) and the kind of
//! *B*. When it says yes, the core presents a `NEWLINE` token whose text is
//! the first line terminator in *B*'s gap, before *B*. The core keeps the
//! stack of open brackets from the tokens consumed; the grammar tells it
//! only which braces hold arms ([`Parser::bump_arms_brace`]). Consecutive
//! line terminators collapse into a single `NEWLINE`, and none follows a
//! `DOC`.
//!
//! In the same way the core turns `///` comments that directly precede an
//! item into `DOC` tokens when the grammar asks ([`Parser::bump_docs`]); a
//! doc comment directly precedes an item when it and every doc comment
//! after it start their lines and only line terminators and indentation
//! separate them from each other and from the item.
//!
//! # Lookahead
//!
//! [`Parser::checkpoint`] and [`Parser::rewind`] save and restore, together,
//! the lexer, the events (with the parents [`CompletedMarker::precede`]
//! gave to earlier nodes, and which completed nodes it may still wrap),
//! the diagnostics, the bracket stack and the token last consumed; [`Parser::probe`] runs a closure and rewinds. This is the
//! lookahead of §3.9 (rules 1(f), 2, 4 and 5 look past the next token). A
//! checkpoint copies the bracket stack inline, so a probe allocates nothing
//! of the core's own while fewer than 25 brackets are open.
//!
//! # Building as it goes
//!
//! The core does not keep the events of the whole file: when a node
//! completes, it builds into the tree the events before that node and
//! before every open marker but the outermost (the root to be), and drops
//! them from its buffer, so the buffer holds about one top-level item at a
//! time and a parse peaks at about the size of the tree it leaves (the
//! memory budget, ruling D-27; see the crate's design note). The outermost
//! marker is built as an open node whose kind is set when it completes; if
//! it is abandoned, or never completed, it stays the `ERROR` node that holds
//! everything, as the `ERROR` root an unfinished parse gets anyway. Nothing
//! is built while a checkpoint lives, so [`Parser::rewind`] and
//! [`Parser::probe`] see and restore the same events as before; the node
//! just completed stays in the buffer, so that it can still be preceded;
//! and the build stops before any node given a parent that is not built
//! yet. The tree is the same as if every event had been kept to the end.
//!
//! The one node just completed that is not in the buffer is the outermost
//! node, built while it was open (the root, or the first node of an
//! expression parsed with no root marker). Preceding it gives it a
//! *wrapper*: the wrapper's marker leaves an abandoned `Start` in the
//! buffer and its kind is kept aside when it completes; while it is the
//! open outermost marker, the core builds as it goes as under an open root,
//! the elements after the wrapped node going outside every node built so
//! far, and the `Finish` of a wrapper, built when no node is open in the
//! tree, records where it ends. When the parse finishes, the core puts
//! every wrapper in front of the tree, the outermost first, in one move of
//! the elements: the parents the buffer would have given. A wrapper can
//! itself be preceded once completed (`a + b + c` with no root marker is a
//! chain of wrappers), at constant cost each, so precede stays O(1) and the
//! move at the end is linear. A wrapper abandoned is forgotten, and the
//! node it wrapped is the outermost node again; one never completed makes
//! no node; a rewind forgets those made after its checkpoint.
//!
//! # What the grammar must do
//!
//! The core checks only the last of these (and, partly, the precede at
//! most once); a grammar that forgets one of the others builds a tree the
//! accessors misread, or decides §2.9 and §2.3(2) wrongly:
//!
//! - read the tokens of a type, type arguments and type parameters
//!   included, in [`LexContext::Type`] ([`Parser::set_context`]), so that a
//!   closing `>` is a token of its own and finishes the line (§2.8(1));
//! - consume the `{` that opens the arms of a `match` (or of a `catch` with
//!   a handler block) with [`Parser::bump_arms_brace`], and call
//!   [`Parser::bump_docs`] where the current token begins an item (not
//!   before checking for the end of the file or a closing brace);
//! - put every element that stands where an accessor of [`crate::ast`]
//!   expects a production, but that the production's type would not accept
//!   (a `LOWER` that is not a built-in type word in a type position, a
//!   stray token among the arguments), inside an `ERROR` node, with a
//!   diagnostic: the accessors skip what they cannot cast, so an element
//!   left bare would vanish from the typed view without a trace;
//! - report the rules that forbid holes in a string, since the checker never
//!   sees such a string: where the grammar requires a `STRING` without
//!   holes (the message of an `invariant`, the name after `as`, the name of
//!   a `test`: §3.3(5); a string in a pattern: §3.8), a string with holes
//!   arrives as a `TEMPLATE` node, which the `STRING` accessors there do not
//!   accept. The grammar reports it with [`Parser::error_with`] and a code
//!   of its own area that names the rule (`R-3.3-5`, `R-3.8-P1`), and wraps
//!   the `TEMPLATE` in an `ERROR` node as above. [`ParseConfig::syntax_error`]
//!   is only for the diagnostics the core makes itself;
//! - complete or abandon markers innermost first, and precede a completed
//!   marker at most once ([`CompletedMarker::precede`]); inside a
//!   lookahead, complete or abandon only the markers opened inside it
//!   ([`Parser::rewind`]);
//! - precede a completed node only until a node that begins after it ends
//!   completes. This is one duty at every depth: the core may build a
//!   top-level node into the tree once it is final, but a node inside an
//!   item is just as final, and the core checks the duty for every node,
//!   in constant time, and panics with the same message at any depth
//!   ([`CompletedMarker::precede`]). [`Parser::recover`] and
//!   [`Parser::err_and_bump`] complete `ERROR` nodes, so they make final
//!   the nodes completed before them (an earlier sibling, say): a node
//!   the grammar may still wrap must be wrapped before it recovers after
//!   it. Wrapping the node just completed (a binary operator, a postfix,
//!   an item around its declaration, the root around its first item) is
//!   always allowed. A marker dropped without being completed or
//!   abandoned makes no node, as documented, but keeps the events after it
//!   in the buffer until a marker opened before it completes.
//!
//! The depth of a tree is not bounded by [`ParseConfig::max_depth`]:
//! [`Parser::enter`] bounds the nesting the grammar recurses through, but
//! [`CompletedMarker::precede`] builds a left-nested chain without
//! recursion, one node per operator, so `a + a + … + a` with a million
//! operators is a legal tree a million nodes deep. Cursors release their
//! parents without recursion, and consumers must walk trees with loops
//! ([`crate::tree::SyntaxNode::preorder`], the iterators of
//! [`crate::tree`]) or bound their own recursion.
//!
//! [`Parser::current_in`] looks at the token in a context other than the
//! current one, but [`Parser::bump`] always consumes in the current context
//! (reading the token again if needed): to consume what was looked at in
//! `ctx`, set the context to `ctx` first.

pub mod decl;
pub mod expr;
pub mod markup;
pub mod pattern;
pub mod recover;
pub mod stmt;
pub mod types;

use std::sync::Arc;

use ryo_base::{Code, Diagnostic, FileId, Span, TextRange};

use crate::kinds::{SyntaxKind, TokenSet};
use crate::token::{LexContext, Token, TokenFlags, TokenSource};
use crate::tree::{GreenSink, GreenTree, SyntaxNode, TriviaKind, trivia_pieces};

/// A kind of open bracket, as §2.9 clause 1 tells them apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Bracket {
    /// `(`.
    Paren,
    /// `[`.
    Square,
    /// The `{` of a hole, inside a string or markup.
    Hole,
    /// A tag, from `<` or `</` to its `>` or `/>`.
    Tag,
    /// The content of an element or fragment (text mode).
    Content,
    /// A string, `sql` or `sh` literal with holes, between its quotes.
    Template,
    /// Any other `{`, `.{` included.
    Brace,
    /// The `{` that opens the arms of a `match`, or of a `catch` with a
    /// handler block.
    ArmsBrace,
}

/// The token *A* of §2.9: the last token before a line terminator, with the
/// context it was read in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Before {
    /// Its kind.
    pub kind: SyntaxKind,
    /// The context it was read in.
    pub context: LexContext,
}

/// The tokens after which a line is unfinished (§2.9 clause 2), apart from
/// `<` and `>`, which count only as comparisons.
const UNFINISHED: TokenSet = TokenSet::new(&[
    SyntaxKind::PLUS,
    SyntaxKind::MINUS,
    SyntaxKind::STAR,
    SyntaxKind::SLASH,
    SyntaxKind::PERCENT,
    SyntaxKind::EQ_EQ,
    SyntaxKind::BANG_EQ,
    SyntaxKind::LT_EQ,
    SyntaxKind::GT_EQ,
    SyntaxKind::AMP_AMP,
    SyntaxKind::PIPE_PIPE,
    SyntaxKind::QUESTION_QUESTION,
    SyntaxKind::DOT_DOT,
    SyntaxKind::DOT_DOT_LT,
    SyntaxKind::IN_KW,
    SyntaxKind::IS_KW,
    SyntaxKind::EQ,
    SyntaxKind::PLUS_EQ,
    SyntaxKind::MINUS_EQ,
    SyntaxKind::STAR_EQ,
    SyntaxKind::SLASH_EQ,
    SyntaxKind::PERCENT_EQ,
    SyntaxKind::FAT_ARROW,
    SyntaxKind::THIN_ARROW,
    SyntaxKind::COLON,
    SyntaxKind::COMMA,
    SyntaxKind::DOT,
    SyntaxKind::QUESTION_DOT,
    SyntaxKind::PIPE,
    SyntaxKind::L_PAREN,
    SyntaxKind::L_BRACK,
    SyntaxKind::L_BRACE,
    SyntaxKind::DOT_L_BRACE,
    SyntaxKind::ELSE_KW,
    SyntaxKind::CATCH_KW,
    SyntaxKind::THROW_KW,
]);

/// The tokens that continue the line before them (§2.9 clause 3).
const CONTINUES: TokenSet = TokenSet::new(&[
    SyntaxKind::DOT,
    SyntaxKind::QUESTION_DOT,
    SyntaxKind::DOT_L_BRACE,
    SyntaxKind::QUESTION_QUESTION,
    SyntaxKind::AMP_AMP,
    SyntaxKind::PIPE_PIPE,
    SyntaxKind::ELSE_KW,
    SyntaxKind::CATCH_KW,
]);

/// Whether a line terminator between `before` (*A*) and a token of kind
/// `after` (*B*) ends a statement, with `innermost` the innermost open
/// bracket (§2.9). Clause 1: inside `(`, `[`, a hole, a tag (or markup
/// content, or a string with holes, where the lexer gives no gaps) it does
/// not. Clause 2: after a token that leaves the line unfinished it does not;
/// `<` and `>` count only when read as comparisons (not in
/// [`LexContext::Type`]). Clause 3: before a token that continues the line
/// it does not; but when the innermost bracket is the `{` of match arms
/// ([`Bracket::ArmsBrace`]), a `.` at the start of a line opens an arm and
/// so ends the statement. Clause 4:
/// otherwise it does.
///
/// Two consequences are decided here too: after a `NEWLINE` (consecutive
/// terminators collapse into one) and after a `DOC` (§2.3(2)) it does not.
#[must_use]
pub fn ends_statement(innermost: Option<Bracket>, before: Before, after: SyntaxKind) -> bool {
    use SyntaxKind as K;
    if matches!(
        innermost,
        Some(
            Bracket::Paren
                | Bracket::Square
                | Bracket::Hole
                | Bracket::Tag
                | Bracket::Content
                | Bracket::Template
        )
    ) {
        return false;
    }
    if matches!(before.kind, K::NEWLINE | K::DOC) {
        return false;
    }
    if UNFINISHED.contains(before.kind) {
        return false;
    }
    if matches!(before.kind, K::LT | K::GT) && before.context != LexContext::Type {
        return false;
    }
    if CONTINUES.contains(after) {
        return innermost == Some(Bracket::ArmsBrace) && after == K::DOT;
    }
    true
}

/// Whether a token of `kind` closes an open bracket `b`: the bracket stack
/// of the core pops to the innermost bracket that the token closes.
fn closes(kind: SyntaxKind, b: Bracket) -> bool {
    use SyntaxKind as K;
    match kind {
        K::R_PAREN => b == Bracket::Paren,
        K::R_BRACK => b == Bracket::Square,
        K::R_BRACE => matches!(b, Bracket::Brace | Bracket::ArmsBrace | Bracket::Hole),
        K::TAG_END | K::TAG_SELF_CLOSE => b == Bracket::Tag,
        K::END_TAG_START | K::FRAGMENT_END => b == Bracket::Content,
        K::STRING_END => b == Bracket::Template,
        _ => false,
    }
}

/// How a parse is configured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseConfig {
    /// The code of the diagnostics the core reports itself ("expected …",
    /// text left after the grammar finished, nesting too deep).
    pub syntax_error: Code,
    /// The deepest nesting [`Parser::enter`] allows (§1.4 requires at least
    /// 256).
    pub max_depth: u32,
}

impl ParseConfig {
    /// The configuration with `syntax_error` and a nesting limit of 512.
    #[must_use]
    pub const fn new(syntax_error: Code) -> ParseConfig {
        ParseConfig {
            syntax_error,
            max_depth: 512,
        }
    }
}

/// The result of a parse: the tree and the diagnostics, in the order found.
#[derive(Clone, Debug)]
pub struct Parse {
    /// The tree. It always holds the whole text.
    pub tree: GreenTree,
    /// The syntax errors.
    pub diagnostics: Vec<Diagnostic>,
}

impl Parse {
    /// The root node of the tree.
    #[must_use]
    pub fn syntax(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.tree.clone())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    /// Opens a node; `None` when the marker was abandoned. `forward_parent`
    /// is the distance to the `Start` of a node that was made its parent by
    /// [`CompletedMarker::precede`].
    Start {
        kind: Option<SyntaxKind>,
        forward_parent: Option<u32>,
    },
    Finish,
    /// A token whose text is `start..end`. Its gap runs from the end of the
    /// token before it (tokens are consumed in text order) to `start`.
    Token {
        kind: SyntaxKind,
        start: u32,
        end: u32,
    },
}

// One event per token and two per node (and one per abandoned marker that
// was not the last event): keep them small, though the buffer holds only
// the events since the last top-level node was built.
const _: () = assert!(std::mem::size_of::<Event>() <= 12);

/// An open marker: the absolute position of its `Start` event and where its
/// node begins (for a marker made by [`CompletedMarker::precede`], where the
/// node it wraps begins).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OpenMarker {
    pos: u32,
    begin: u32,
    /// The least `begin` of this marker and the open markers before it, the
    /// outermost excepted (`u32::MAX` for the outermost itself).
    inner_begin: u32,
}

impl OpenMarker {
    /// A marker opened at `pos`, beginning at `begin`, after `below`.
    fn new(pos: u32, begin: u32, below: Option<&OpenMarker>) -> OpenMarker {
        let inner_begin = below.map_or(u32::MAX, |m| m.inner_begin.min(begin));
        OpenMarker {
            pos,
            begin,
            inner_begin,
        }
    }
}

/// The outermost marker, once the core has begun to build it into the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Root {
    /// Nothing is built yet: every event is in the buffer.
    Unbuilt,
    /// The outermost marker, whose `Start` is event `pos`, is built as the
    /// node at element `elem`.
    Built {
        pos: u32,
        elem: u32,
        state: RootState,
    },
}

/// What became of the outermost marker after it was built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RootState {
    /// Still open.
    Open,
    /// Completed; its kind is in the tree.
    Done,
    /// Abandoned: it stays in the tree as the `ERROR` node that holds
    /// everything, as the `ERROR` root an abandoned outermost marker leaves.
    Abandoned,
}

/// A node given to the outermost node after the core built it: made by
/// [`CompletedMarker::precede`] of the completed root (built while open),
/// or of the wrapper made before it. Its elements are built where they
/// are, outside every node in the tree being built, and the wrappers are
/// put in front of the root in one move when the parse finishes, as the
/// parents a precede gives in the buffer would have been.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Wrapper {
    /// The absolute position of its marker's `Start` event, which stays an
    /// abandoned one (no node is opened there).
    pos: u32,
    /// Its kind, once its marker has completed.
    kind: Option<SyntaxKind>,
    /// The number of elements in the tree when its `Finish` was built
    /// (`u32::MAX` before).
    end: u32,
}

/// The bytes of the shared count of live checkpoints.
const LIVE_BYTES: usize = 2 * std::mem::size_of::<usize>();

/// Pushes onto `v`; returns the bytes of the old buffer when it grew.
fn push_counted<T>(v: &mut Vec<T>, value: T) -> Option<usize> {
    let cap = v.capacity();
    v.push(value);
    (v.capacity() != cap).then_some(cap * std::mem::size_of::<T>())
}

/// The token the parser sees at the current position.
#[derive(Clone, Debug)]
enum View {
    /// The lexer's token itself.
    Plain,
    /// A `NEWLINE` synthesised from the first line terminator in the token's
    /// gap: its gap and its text.
    Newline { gap: TextRange, range: TextRange },
}

#[derive(Clone, Debug)]
struct Peeked<C> {
    ctx: LexContext,
    /// The lexer before it read `token`.
    before: C,
    token: Token,
    view: View,
}

/// The parser core over a [`TokenSource`].
#[derive(Debug)]
pub struct Parser<S: TokenSource> {
    src: S,
    file: FileId,
    config: ParseConfig,
    ctx: LexContext,
    /// The events not yet built into `sink`; `events[0]` is event number
    /// `base` of the parse. Positions in markers are absolute.
    events: Vec<Event>,
    base: u32,
    /// The open markers, outermost first.
    open: Vec<OpenMarker>,
    /// The tree built so far.
    sink: GreenSink,
    root: Root,
    /// The wrappers of the root, innermost first, and how many of them
    /// have had their `Finish` built (they end innermost first).
    wrappers: Vec<Wrapper>,
    wrappers_closed: usize,
    /// Shared with every live checkpoint: nothing is built while one lives.
    live: Arc<()>,
    /// Scratch for the kinds of a chain of forward parents.
    kinds: Vec<SyntaxKind>,
    /// While nothing is built: the events before `quiet` are all abandoned
    /// markers, and those before `bare` hold no token and no completed node
    /// (absolute positions), so that each check of [`Parser::build_settled`]
    /// reads every event at most once.
    quiet: u32,
    bare: u32,
    /// The most bytes held at once so far (see [`Parser::heap_bytes`]).
    peak: usize,
    diagnostics: Vec<Diagnostic>,
    peeked: Option<Peeked<S::Checkpoint>>,
    brackets: Vec<Bracket>,
    /// The positions of the `Start` events in the buffer given a forward
    /// parent by [`CompletedMarker::precede`], in order, so that a rewind
    /// can undo the links made after its checkpoint, and building can stop
    /// short of a node whose parent is not built yet.
    links: Vec<u32>,
    /// The greatest absolute position at which a completed node begins
    /// (where the innermost node of its chain of precede begins; 0 before
    /// any node completes). A completed node whose `Finish` lies before it
    /// can no longer be preceded: a node that begins after it ends has
    /// completed (see [`CompletedMarker::precede`]).
    done_begin: u32,
    prev: Option<Before>,
    consumed_to: u32,
    recovery: Vec<TokenSet>,
    depth: u32,
    depth_reported: bool,
    eof_done: bool,
    /// The next `L_BRACE` consumed opens a `match` or `catch` body.
    arms_next: bool,
}

/// A saved state of a [`Parser`]; see [`Parser::checkpoint`]. While one
/// lives, the parser builds nothing into the tree, so that it can rewind.
#[derive(Debug)]
pub struct ParserCheckpoint<C> {
    lexer: C,
    /// The absolute number of events.
    events: u32,
    /// Counted by the parser as a live checkpoint until dropped.
    _live: Arc<()>,
    diagnostics: usize,
    peeked: Option<Peeked<C>>,
    brackets: SavedBrackets,
    links: usize,
    done_begin: u32,
    prev: Option<Before>,
    consumed_to: u32,
    recovery: usize,
    depth: u32,
    depth_reported: bool,
    eof_done: bool,
    ctx: LexContext,
}

/// How many open brackets a checkpoint copies without allocating.
const INLINE_BRACKETS: usize = 24;

/// A copy of the bracket stack in a checkpoint: inline while the nesting is
/// shallow, as it nearly always is, so that a lookahead allocates nothing
/// for it.
#[derive(Clone, Debug)]
enum SavedBrackets {
    Inline {
        len: u8,
        items: [Bracket; INLINE_BRACKETS],
    },
    Heap(Vec<Bracket>),
}

impl SavedBrackets {
    fn save(brackets: &[Bracket]) -> SavedBrackets {
        if brackets.len() <= INLINE_BRACKETS {
            let mut items = [Bracket::Paren; INLINE_BRACKETS];
            items[..brackets.len()].copy_from_slice(brackets);
            SavedBrackets::Inline {
                len: brackets.len() as u8,
                items,
            }
        } else {
            SavedBrackets::Heap(brackets.to_vec())
        }
    }

    /// Puts the copy back into `into`, reusing its allocation when inline.
    fn restore(self, into: &mut Vec<Bracket>) {
        match self {
            SavedBrackets::Inline { len, items } => {
                into.clear();
                into.extend_from_slice(&items[..usize::from(len)]);
            }
            SavedBrackets::Heap(v) => *into = v,
        }
    }
}

/// An open node; complete it with [`Marker::complete`] or drop it from the
/// tree with [`Marker::abandon`]. A marker that is neither makes no node,
/// as if abandoned.
#[derive(Debug)]
#[must_use = "a marker must be completed or abandoned"]
pub struct Marker {
    pos: u32,
    begin: u32,
    /// The position of the completed node that names this one as its
    /// forward parent ([`CompletedMarker::precede`]); abandoning the marker
    /// removes that link.
    child: Option<u32>,
}

/// A completed node, which can still be given a new parent.
#[derive(Clone, Copy, Debug)]
pub struct CompletedMarker {
    pos: u32,
    /// Where the node begins: the `Start` of the innermost node of its
    /// chain of [`CompletedMarker::precede`].
    begin: u32,
    /// The absolute position of its `Finish` event.
    end: u32,
    kind: SyntaxKind,
}

impl Marker {
    /// Closes the node as a node of `kind`.
    ///
    /// # Panics
    ///
    /// If `kind` is not a node kind.
    pub fn complete<S: TokenSource>(self, p: &mut Parser<S>, kind: SyntaxKind) -> CompletedMarker {
        assert!(kind.is_node(), "{kind:?} is not a node kind");
        if let Some(w) = p.wrappers.last_mut()
            && w.pos == self.pos
        {
            // A wrapper of the root: its `Start` stays abandoned in the
            // buffer, and the kind is put in front of the root at the end.
            debug_assert!(w.kind.is_none(), "a wrapper of the root completed twice");
            w.kind = Some(kind);
        } else if self.pos >= p.base {
            if let Event::Start { kind: k, .. } = &mut p.events[(self.pos - p.base) as usize] {
                *k = Some(kind);
            }
        } else {
            p.root_decided(self.pos, Some(kind));
        }
        let end = p.base + p.events.len() as u32;
        p.push_event(Event::Finish);
        p.close_open(self.pos);
        // Every node completed before this one began before its `Finish`;
        // a node that begins after a completed node ends raises the figure
        // past that node's `Finish` (see `CompletedMarker::precede`).
        p.done_begin = p.done_begin.max(self.begin);
        let done = CompletedMarker {
            pos: self.pos,
            begin: self.begin,
            end,
            kind,
        };
        p.build_settled(done.begin);
        done
    }

    /// Drops the node: its children become children of its parent. When the
    /// marker was made by [`CompletedMarker::precede`], the node it was to
    /// wrap stays where it was and can be preceded again.
    pub fn abandon<S: TokenSource>(self, p: &mut Parser<S>) {
        p.close_open(self.pos);
        if p.wrappers.last().is_some_and(|w| w.pos == self.pos) {
            // A wrapper of the root: it makes no node, and the node it was
            // to wrap is the outermost again. Its `Start` is an abandoned
            // one already, and can go if it is the last event.
            p.wrappers.pop();
            if self.pos >= p.base && (self.pos - p.base) as usize + 1 == p.events.len() {
                p.events.pop();
            }
            return;
        }
        if self.pos < p.base {
            p.root_decided(self.pos, None);
            return;
        }
        if let Some(child) = self.child
            && child >= p.base
            && let Event::Start { forward_parent, .. } = &mut p.events[(child - p.base) as usize]
            && *forward_parent == Some(self.pos - child)
        {
            *forward_parent = None;
        }
        // No event names this one now, so it can go if it is the last.
        let at = (self.pos - p.base) as usize;
        if at + 1 == p.events.len() {
            p.events.pop();
        } else if let Event::Start { kind, .. } = &mut p.events[at] {
            *kind = None;
        }
    }
}

impl CompletedMarker {
    /// Opens a new node that will be the parent of this one, beginning
    /// where this one begins.
    ///
    /// A node has one parent: precede a completed marker at most once (to
    /// wrap it twice, precede the marker the first `precede` completes),
    /// unless the marker the first `precede` returned was abandoned, or a
    /// rewind went back to before it ([`Parser::rewind`] undoes the link).
    /// [`CompletedMarker`] is `Copy`, so this cannot be checked by the type
    /// system; a debug build panics on a second `precede` of the same node
    /// (any build, when the node is the outermost node built while open, or
    /// a wrapper of it).
    ///
    /// A completed node can be preceded only until a node that begins
    /// after it ends completes; from then on it is final. This is one duty
    /// at every depth, inside an item as at the top level (where the core
    /// may have built the node into the tree by then). [`Parser::recover`]
    /// and [`Parser::err_and_bump`] complete `ERROR` nodes, so they too
    /// make final the nodes completed before them, such as an earlier
    /// sibling. A rewind takes back the nodes completed after its
    /// checkpoint, and with them the nodes they made final.
    ///
    /// The node just completed can always be preceded, whatever the core
    /// has built: the outermost node, built while it was open, gets a
    /// wrapper that the core puts in front of it when the parse finishes
    /// (see "Building as it goes" in the [module documentation](self)), in
    /// constant time, so a left-nested chain at the top level stays linear.
    ///
    /// # Panics
    ///
    /// In any build, at any depth, if a node that begins after this one
    /// ends has completed (the duty above). The core keeps the greatest
    /// position at which a completed node begins, so the check is one
    /// comparison here and one maximum in [`Marker::complete`].
    pub fn precede<S: TokenSource>(self, p: &mut Parser<S>) -> Marker {
        // Every node completed before this one began before its `Finish`;
        // one beginning after it puts the figure past it. Nodes made by
        // precede (wrappers of the root included) begin where the node they
        // wrap begins, so wrapping does not count.
        assert!(
            p.done_begin <= self.end,
            "a completed {:?} node was preceded after a node that begins after \
             it ends had completed: a completed node can be preceded only until \
             such a node completes (a duty of the grammar, at every depth)",
            self.kind
        );
        if p.wrappable(self.pos) {
            let m = p.start_at(self.begin);
            let grew = push_counted(
                &mut p.wrappers,
                Wrapper {
                    pos: m.pos,
                    kind: None,
                    end: u32::MAX,
                },
            );
            p.track_grew(grew);
            return m;
        }
        // Not reached by a grammar that keeps its duties: with the check
        // above, a node built into the tree has a parent already (a
        // wrapper of the root), or a node around it has completed.
        assert!(
            self.pos >= p.base,
            "a {:?} node built into the tree already was preceded: it has a \
             parent already, or a node around it has completed",
            self.kind
        );
        // Any node the grammar may precede completed after the last wrapper
        // was made (every marker was closed when it was); one that did not
        // is that wrapper or an older one, wrapped already.
        assert!(
            p.wrappers.last().is_none_or(|w| self.pos > w.pos),
            "a completed {:?} node was preceded twice (a wrapper of the outermost \
             node, or a node inside it)",
            self.kind
        );
        let mut m = p.start_at(self.begin);
        m.child = Some(self.pos);
        if let Event::Start { forward_parent, .. } = &mut p.events[(self.pos - p.base) as usize] {
            debug_assert!(
                forward_parent.is_none(),
                "a completed {:?} node was preceded twice",
                self.kind
            );
            *forward_parent = Some(m.pos - self.pos);
        }
        let grew = push_counted(&mut p.links, self.pos);
        p.track_grew(grew);
        m
    }

    /// The node's kind.
    #[must_use]
    pub fn kind(self) -> SyntaxKind {
        self.kind
    }
}

/// The run of doc comments at the end of the trivia `gap` of `text` that
/// directly precedes the token after the gap (see [`Parser::bump_docs`]):
/// the range from the first comment of the run to the end of the gap, and
/// the number of comments. A doc comment belongs to the run when it starts
/// its line (after indentation only) and is followed by a line terminator,
/// and only indentation and such lines lie between it and the token; a
/// blank line, a plain comment or a comment after code on its line ends
/// the run.
fn doc_run(text: &str, gap: TextRange) -> Option<(TextRange, usize)> {
    let at_line_start = gap.start() == 0 || text.as_bytes()[gap.start() as usize - 1] == b'\n';
    let mut run: Option<u32> = None;
    let mut count = 0usize;
    // Whether a comment on the current line would start it.
    let mut line_open = at_line_start;
    // Whether the current line holds a doc comment that started it.
    let mut line_doc = false;
    for piece in trivia_pieces(&text[gap.to_usize()], gap.start()) {
        match piece.kind {
            TriviaKind::Whitespace => {}
            TriviaKind::DocComment if line_open => {
                run.get_or_insert(piece.range.start());
                count += 1;
                line_open = false;
                line_doc = true;
            }
            TriviaKind::DocComment | TriviaKind::Comment => {
                run = None;
                count = 0;
                line_open = false;
                line_doc = false;
            }
            TriviaKind::LineEnd => {
                if !line_doc {
                    run = None;
                    count = 0;
                }
                line_open = true;
                line_doc = false;
            }
        }
    }
    // A doc comment on the token's own line has no line terminator after it.
    if line_doc {
        return None;
    }
    run.map(|start| (TextRange::new(start, gap.end()), count))
}

/// Whether the text of an `ERROR_TOKEN` is that of a name (or a number) the
/// lexer rejected, such as `myVar`, and no character that begins no token.
fn is_rejected_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_alphanumeric() || c == '_')
}

fn first_line_end(text: &str, gap: TextRange) -> Option<TextRange> {
    let g = &text[gap.to_usize()];
    let i = g.find(['\n', '\r'])?;
    let len = if g.as_bytes()[i] == b'\r' { 2 } else { 1 };
    Some(TextRange::at(gap.start() + i as u32, len))
}

impl<S: TokenSource> Parser<S> {
    /// A parser reading `src`, whose diagnostics are in `file`.
    pub fn new(src: S, file: FileId, config: ParseConfig) -> Parser<S> {
        Parser {
            src,
            file,
            config,
            ctx: LexContext::Code,
            events: Vec::new(),
            base: 0,
            open: Vec::new(),
            sink: GreenSink::default(),
            root: Root::Unbuilt,
            wrappers: Vec::new(),
            wrappers_closed: 0,
            live: Arc::new(()),
            kinds: Vec::new(),
            quiet: 0,
            bare: 0,
            peak: LIVE_BYTES,
            diagnostics: Vec::new(),
            peeked: None,
            brackets: Vec::new(),
            links: Vec::new(),
            done_begin: 0,
            prev: None,
            consumed_to: 0,
            recovery: Vec::new(),
            depth: 0,
            depth_reported: false,
            eof_done: false,
            arms_next: false,
        }
    }

    /// The text being parsed.
    pub fn text(&self) -> &str {
        self.src.text()
    }

    /// What the tokens are read from: a lexer, whose own memory no figure
    /// of the parser counts ([`Parser::heap_bytes`]).
    pub fn source(&self) -> &S {
        &self.src
    }

    /// The configuration.
    pub fn config(&self) -> ParseConfig {
        self.config
    }

    /// The context in which tokens are read now.
    pub fn context(&self) -> LexContext {
        self.ctx
    }

    /// Sets the context in which tokens are read, and returns the old one.
    /// A token already looked at is read again if the context changes.
    pub fn set_context(&mut self, ctx: LexContext) -> LexContext {
        std::mem::replace(&mut self.ctx, ctx)
    }

    /// The innermost open bracket.
    pub fn innermost_bracket(&self) -> Option<Bracket> {
        self.brackets.last().copied()
    }

    fn fill(&mut self, ctx: LexContext) {
        if let Some(p) = &self.peeked {
            if p.ctx == ctx {
                return;
            }
            let p = self.peeked.take().map(|p| p.before);
            if let Some(before) = p {
                self.src.rewind(before);
            }
        }
        loop {
            let before = self.src.checkpoint();
            let mut token = self.src.next_token(ctx);
            if token.gap.start() < self.consumed_to {
                token.gap = TextRange::new(self.consumed_to.min(token.gap.end()), token.gap.end());
            }
            let view = self.view_of(&token);
            if matches!(view, View::Plain) && token.kind == SyntaxKind::ERROR_TOKEN {
                self.consume_token(&token, SyntaxKind::ERROR_TOKEN, ctx, false);
                continue;
            }
            self.peeked = Some(Peeked {
                ctx,
                before,
                token,
                view,
            });
            return;
        }
    }

    fn view_of(&self, token: &Token) -> View {
        let Some(prev) = self.prev else {
            return View::Plain;
        };
        let Some(lt) = first_line_end(self.src.text(), token.gap) else {
            return View::Plain;
        };
        if ends_statement(self.innermost_bracket(), prev, token.kind) {
            View::Newline {
                gap: TextRange::new(token.gap.start(), lt.start()),
                range: lt,
            }
        } else {
            View::Plain
        }
    }

    fn peeked(&mut self, ctx: LexContext) -> &Peeked<S::Checkpoint> {
        self.fill(ctx);
        match &self.peeked {
            Some(p) => p,
            None => unreachable!("fill leaves a token"),
        }
    }

    /// The kind of the current token, read in the current context:
    /// `NEWLINE` where §2.9 makes one.
    pub fn current(&mut self) -> SyntaxKind {
        self.current_in(self.ctx)
    }

    /// The kind of the current token, read in `ctx`. This only looks: the
    /// context in which [`Parser::bump`] consumes stays
    /// [`Parser::context`].
    pub fn current_in(&mut self, ctx: LexContext) -> SyntaxKind {
        let p = self.peeked(ctx);
        match p.view {
            View::Plain => p.token.kind,
            View::Newline { .. } => SyntaxKind::NEWLINE,
        }
    }

    /// The range of the current token's text.
    pub fn current_range(&mut self) -> TextRange {
        let p = self.peeked(self.ctx);
        match p.view {
            View::Plain => p.token.range,
            View::Newline { range, .. } => range,
        }
    }

    /// The range of the trivia before the current token.
    pub fn current_gap(&mut self) -> TextRange {
        let p = self.peeked(self.ctx);
        match p.view {
            View::Plain => p.token.gap,
            View::Newline { gap, .. } => gap,
        }
    }

    /// The current token's text.
    pub fn current_text(&mut self) -> &str {
        let r = self.current_range();
        &self.src.text()[r.to_usize()]
    }

    /// The current token's flags.
    pub fn current_flags(&mut self) -> TokenFlags {
        let p = self.peeked(self.ctx);
        match p.view {
            View::Plain => p.token.flags,
            View::Newline { .. } => TokenFlags::NONE,
        }
    }

    /// Whether a line terminator lies in the trivia before the current token
    /// (whether or not it made a `NEWLINE`).
    pub fn line_end_before(&mut self) -> bool {
        let (newline, gap) = {
            let p = self.peeked(self.ctx);
            (matches!(p.view, View::Newline { .. }), p.token.gap)
        };
        newline || first_line_end(self.src.text(), gap).is_some()
    }

    /// Whether the current token is of `kind`.
    pub fn at(&mut self, kind: SyntaxKind) -> bool {
        self.current() == kind
    }

    /// Whether the current token's kind is in `set`.
    pub fn at_set(&mut self, set: TokenSet) -> bool {
        set.contains(self.current())
    }

    /// Whether the current token is the word `kind` (§2.5): a reserved word
    /// of that kind, or a `LOWER` with the word's text.
    pub fn at_word(&mut self, kind: SyntaxKind) -> bool {
        let current = self.current();
        current == kind
            || (current == SyntaxKind::LOWER && Some(self.current_text()) == kind.fixed_text())
    }

    /// Whether the current token is at the end of the file.
    pub fn at_eof(&mut self) -> bool {
        self.at(SyntaxKind::EOF)
    }

    /// Consumes the current token, whatever it is, as a child of the
    /// innermost open node. At the end of the file it consumes `EOF` once
    /// and then does nothing.
    pub fn bump(&mut self) {
        let ctx = self.ctx;
        self.fill(ctx);
        let Some(mut p) = self.peeked.take() else {
            return;
        };
        match p.view {
            View::Newline { gap, range } => {
                self.push_token(SyntaxKind::NEWLINE, gap, range);
                self.prev = Some(Before {
                    kind: SyntaxKind::NEWLINE,
                    context: ctx,
                });
                p.token.gap = TextRange::new(range.end(), p.token.gap.end());
                p.view = self.view_of(&p.token);
                self.peeked = Some(p);
                self.settle(ctx);
            }
            View::Plain => {
                if p.token.kind == SyntaxKind::EOF {
                    if self.eof_done {
                        self.peeked = Some(p);
                        return;
                    }
                    self.eof_done = true;
                }
                let kind = p.token.kind;
                self.consume_token(&p.token, kind, ctx, true);
                if kind == SyntaxKind::EOF {
                    // Keep answering EOF without reading past the end.
                    self.peeked = Some(p);
                }
            }
        }
    }

    /// Consumes the current token as `kind`: a header or body word read as
    /// `LOWER` becomes its word kind where it has its meaning.
    ///
    /// # Panics
    ///
    /// If `kind` has fixed text and the current token's text differs, or
    /// `kind` has none.
    pub fn bump_remap(&mut self, kind: SyntaxKind) {
        let ctx = self.ctx;
        self.fill(ctx);
        let range = self.current_range();
        let text = &self.src.text()[range.to_usize()];
        assert!(
            kind.fixed_text() == Some(text),
            "cannot read {text:?} as {kind:?}"
        );
        let Some(p) = self.peeked.take() else { return };
        self.consume_token(&p.token, kind, ctx, true);
    }

    /// Consumes the current `{` as one that opens arms ([`Bracket::ArmsBrace`]):
    /// inside it, a `.` first on its line opens a new arm (§2.9 clause 3).
    pub fn bump_arms_brace(&mut self) {
        self.arms_next = true;
        self.bump();
        self.arms_next = false;
    }

    /// Records a token. Its gap must begin where the last token ended.
    fn push_token(&mut self, kind: SyntaxKind, gap: TextRange, range: TextRange) {
        debug_assert_eq!(
            gap.start(),
            self.consumed_to,
            "tokens are consumed in text order"
        );
        debug_assert_eq!(gap.end(), range.start());
        self.push_event(Event::Token {
            kind,
            start: range.start(),
            end: range.end(),
        });
        self.consumed_to = range.end();
    }

    fn push_event(&mut self, event: Event) {
        let grew = push_counted(&mut self.events, event);
        self.track_grew(grew);
    }

    /// Records the bytes held now, plus `freed`: the old buffer of a vector
    /// that has just grown, which was held together with the new one.
    fn track(&mut self, freed: usize) {
        self.peak = self.peak.max(self.heap_bytes() + freed);
    }

    fn track_grew(&mut self, grew: Option<usize>) {
        if let Some(freed) = grew {
            self.track(freed);
        }
    }

    /// Forgets the open markers from the one at `pos` on: the marker at
    /// `pos` was completed or abandoned, and markers opened after it that
    /// are still listed were dropped.
    fn close_open(&mut self, pos: u32) {
        while self.open.last().is_some_and(|m| m.pos >= pos) {
            self.open.pop();
        }
    }

    /// The outermost marker, already built while open, was completed as
    /// `kind` or abandoned (`None`).
    fn root_decided(&mut self, pos: u32, kind: Option<SyntaxKind>) {
        let Root::Built {
            pos: root,
            elem,
            state,
        } = &mut self.root
        else {
            unreachable!("only the outermost marker is built while open")
        };
        assert_eq!(*root, pos, "only the outermost marker is built while open");
        match kind {
            Some(kind) => {
                self.sink.set_kind(*elem, kind);
                *state = RootState::Done;
            }
            None => {
                self.sink.set_kind(*elem, SyntaxKind::ERROR);
                *state = RootState::Abandoned;
            }
        }
    }

    /// Builds into the tree the events no marker can change any more, after
    /// a node beginning at event `begin` completed: those before `begin`
    /// and before where every open marker but the outermost begins; the
    /// outermost must begin the tree. Nothing is built while a checkpoint
    /// lives. The node just completed stays in the buffer, so that it can
    /// still be preceded; the nodes built are final by the grammar's duty (a
    /// node completed before another that begins after it ends cannot be
    /// preceded any more). Amortized constant time per call, but for the
    /// scan of the log of preceded nodes when something is built, each of
    /// which is built soon after.
    fn build_settled(&mut self, begin: u32) {
        if Arc::strong_count(&self.live) > 1 {
            return;
        }
        let Some(&outer) = self.open.first() else {
            return;
        };
        // Bounded by where every open marker but the outermost begins, so
        // that nothing an open marker may still wrap is built, and constant
        // time when nothing new can be built (as while a chain of precede
        // grows under the root).
        let to = match self.open.last() {
            Some(inner) if self.open.len() > 1 => begin.min(inner.inner_begin),
            _ => begin,
        };
        if to <= self.base || begin <= outer.begin {
            return;
        }
        let empty = Event::Start {
            kind: None,
            forward_parent: None,
        };
        match self.root {
            Root::Built {
                pos,
                state: RootState::Open,
                ..
            } if pos == outer.pos => {}
            // The completed root wrapped by the open outermost marker: its
            // elements are built outside every node, before the wrapper is
            // put in front at the end.
            Root::Built {
                state: RootState::Done,
                ..
            } if self
                .wrappers
                .last()
                .is_some_and(|w| w.pos == outer.pos && w.kind.is_none()) => {}
            Root::Built { .. } => return,
            Root::Unbuilt => {
                // Nothing but abandoned markers may lie before the outermost.
                let base = self.base;
                let end = outer.begin.min(base + self.events.len() as u32);
                self.quiet = self.quiet.max(base);
                while self.quiet < end && self.events[(self.quiet - base) as usize] == empty {
                    self.quiet += 1;
                }
                if self.quiet < outer.begin {
                    return;
                }
                // Build the outermost marker only with an element of its
                // own (its own `Start` is not one while it is open):
                // abandoned later, it then stays an `ERROR` node with at
                // least two children, as the `ERROR` root it would leave.
                let from = self.bare.max(base);
                let own = self.events[(from - base) as usize..(to - base) as usize]
                    .iter()
                    .any(|e| matches!(e, Event::Token { .. } | Event::Start { kind: Some(_), .. }));
                if !own {
                    self.bare = to;
                    return;
                }
            }
        }
        // A node whose forward parent lies at or after `to` cannot be built
        // yet. With the bound above, the grammar's duties (innermost first,
        // precede only the node just completed) leave only one such parent:
        // a marker made by precede and dropped, no longer open, which makes
        // no node (as if abandoned), so its link goes. Any other means a
        // grammar broke a duty, and nothing is built now rather than a node
        // torn apart.
        let base = self.base;
        let mut crossing = false;
        for &c in &self.links {
            if c < base || c >= to {
                continue;
            }
            let at = (c - base) as usize;
            let Event::Start {
                forward_parent: Some(d),
                ..
            } = self.events[at]
            else {
                continue;
            };
            let parent = c + d;
            if parent < to {
                continue;
            }
            let dropped = matches!(
                self.events.get((parent - base) as usize),
                Some(Event::Start { kind: None, .. })
            ) && self.open.binary_search_by_key(&parent, |m| m.pos).is_err();
            if dropped {
                if let Event::Start { forward_parent, .. } = &mut self.events[at] {
                    *forward_parent = None;
                }
            } else {
                crossing = true;
            }
        }
        if crossing {
            return;
        }
        let root = matches!(self.root, Root::Unbuilt).then_some(outer.pos);
        self.build_events((to - base) as usize, root);
    }

    /// Builds the first `n` events of the buffer into the tree, the open
    /// outermost marker at `root` (if any) as a node whose kind is decided
    /// later, and drops them from the buffer.
    fn build_events(&mut self, n: usize, root: Option<u32>) {
        let kinds = self.kinds.capacity();
        let (built, grew) = replay(
            &mut self.events[..n],
            self.base,
            self.src.text(),
            &mut self.sink,
            &mut self.kinds,
            root,
            Front {
                wrappers: &mut self.wrappers,
                closed: &mut self.wrappers_closed,
            },
        );
        if let (Some(elem), Some(pos)) = (built, root) {
            self.root = Root::Built {
                pos,
                elem,
                state: RootState::Open,
            };
        }
        // Building only adds to what is held, so the figure after it, with
        // the largest copy it made, bounds the bytes held during it.
        self.track_grew(grew);
        if self.kinds.capacity() != kinds {
            self.track(kinds * std::mem::size_of::<SyntaxKind>());
        }
        self.events.drain(..n);
        self.base += n as u32;
        let base = self.base;
        self.links.retain(|&c| c >= base);
    }

    /// Consumes the token now looked at if it is an `ERROR_TOKEN` that no
    /// `NEWLINE` stands before, as [`Parser::fill`] does when it reads one:
    /// the grammar never sees error tokens.
    fn settle(&mut self, ctx: LexContext) {
        let error = matches!(
            &self.peeked,
            Some(p) if matches!(p.view, View::Plain) && p.token.kind == SyntaxKind::ERROR_TOKEN
        );
        if error && let Some(p) = self.peeked.take() {
            self.consume_token(&p.token, SyntaxKind::ERROR_TOKEN, ctx, false);
        }
    }

    fn consume_token(&mut self, token: &Token, kind: SyntaxKind, ctx: LexContext, track: bool) {
        self.push_token(kind, token.gap, token.range);
        debug_assert!(
            kind != SyntaxKind::PATH || !token.errors.is_empty() || {
                let t = &self.src.text()[token.range.to_usize()];
                t.len() >= 2 && t.starts_with('"') && t.ends_with('"')
            },
            "a well-formed PATH token is in double quotes (§2.7)"
        );
        for e in &token.errors {
            let grew = push_counted(
                &mut self.diagnostics,
                Diagnostic::new(e.code, Span::new(self.file, e.range), e.message.clone()),
            );
            self.track_grew(grew);
        }
        if track {
            self.track_bracket(token, kind);
            self.prev = Some(Before { kind, context: ctx });
        } else if is_rejected_name(&self.src.text()[token.range.to_usize()]) {
            // It ends its line as the name it stands for would (§2.9).
            self.prev = Some(Before {
                kind: SyntaxKind::LOWER,
                context: ctx,
            });
        }
    }

    /// The index of the innermost open bracket that a token of `kind` would
    /// close, if `kind` closes brackets and one of its kind is open.
    fn closed_by(&self, kind: SyntaxKind) -> Option<usize> {
        self.brackets.iter().rposition(|b| closes(kind, *b))
    }

    fn track_bracket(&mut self, token: &Token, kind: SyntaxKind) {
        use SyntaxKind as K;
        // A closing token pops the innermost bracket it closes and every
        // bracket opened after it.
        if let Some(i) = self.closed_by(kind) {
            self.brackets.truncate(i);
        }
        let opened = match kind {
            K::L_PAREN => Bracket::Paren,
            K::L_BRACK => Bracket::Square,
            K::L_BRACE if token.flags.contains(TokenFlags::OPENS_HOLE) => Bracket::Hole,
            K::L_BRACE if self.arms_next => Bracket::ArmsBrace,
            K::L_BRACE | K::DOT_L_BRACE => Bracket::Brace,
            K::TAG_START | K::END_TAG_START => Bracket::Tag,
            K::TAG_END if token.flags.contains(TokenFlags::OPENS_CONTENT) => Bracket::Content,
            K::FRAGMENT_START => Bracket::Content,
            K::STRING_START | K::SQL_START | K::SH_START => Bracket::Template,
            _ => return,
        };
        let grew = push_counted(&mut self.brackets, opened);
        self.track_grew(grew);
    }

    /// Turns the `///` comments that directly precede the current token into
    /// `DOC` tokens, consumed as children of the innermost open node, and
    /// returns how many there were.
    ///
    /// Call it only where the current token begins an `item` (§3.2), after
    /// any separators: the core cannot tell what begins an item (a header
    /// word is a `LOWER` until the grammar remaps it), so it trusts the
    /// grammar to have checked. It does nothing and returns 0 while the
    /// current token is a `NEWLINE`, and at the end of the file, where a doc
    /// comment precedes no item and stays trivia (§2.3(2)).
    ///
    /// It allocates nothing: one pass over the trivia pieces of the gap
    /// finds the run of doc comments that ends at the token, and a second
    /// pass over that run consumes them.
    pub fn bump_docs(&mut self) -> usize {
        let ctx = self.ctx;
        self.fill(ctx);
        let Some(p) = &self.peeked else { return 0 };
        if !matches!(p.view, View::Plain) || p.token.kind == SyntaxKind::EOF {
            return 0;
        }
        let gap = p.token.gap;
        let Some((run, count)) = doc_run(self.src.text(), gap) else {
            return 0;
        };
        // `start` is where the next DOC's gap begins; `at` where the search
        // for the next comment of the run begins (the run may begin after
        // other trivia, doc comments that do not reach the token included).
        let mut start = gap.start();
        let mut at = run.start();
        for _ in 0..count {
            // Only white space and line terminators lie between the comments
            // of a run.
            let rest = TextRange::new(at, run.end());
            let piece = trivia_pieces(&self.src.text()[rest.to_usize()], rest.start())
                .find(|piece| piece.kind == TriviaKind::DocComment);
            let Some(piece) = piece else {
                unreachable!("doc_run counted every doc comment of the run")
            };
            self.push_token(
                SyntaxKind::DOC,
                TextRange::new(start, piece.range.start()),
                piece.range,
            );
            start = piece.range.end();
            at = start;
        }
        self.prev = Some(Before {
            kind: SyntaxKind::DOC,
            context: ctx,
        });
        if let Some(p) = &mut self.peeked {
            p.token.gap = TextRange::new(start, p.token.gap.end());
            p.view = View::Plain;
        }
        self.settle(ctx);
        count
    }

    /// Consumes the current token if it is of `kind`.
    pub fn eat(&mut self, kind: SyntaxKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Consumes the current token if it is of `kind`; otherwise reports
    /// "expected …" at the current token and consumes nothing.
    pub fn expect(&mut self, kind: SyntaxKind) -> bool {
        if self.eat(kind) {
            return true;
        }
        let found = self.current();
        self.error(format!("expected {kind}, found {found}"));
        false
    }

    /// Reports `message` with the configured syntax-error code at the
    /// current token.
    pub fn error(&mut self, message: impl Into<String>) {
        let code = self.config.syntax_error;
        self.error_with(code, message);
    }

    /// Reports `message` with `code` at the current token.
    pub fn error_with(&mut self, code: Code, message: impl Into<String>) {
        let range = self.current_range();
        self.error_at(code, range, message);
    }

    /// Reports `message` with `code` at `range`.
    pub fn error_at(&mut self, code: Code, range: TextRange, message: impl Into<String>) {
        let grew = push_counted(
            &mut self.diagnostics,
            Diagnostic::new(code, Span::new(self.file, range), message),
        );
        self.track_grew(grew);
    }

    /// Reports `message` and consumes the current token inside an `ERROR`
    /// node (nothing is consumed at the end of the file). Like any node
    /// that completes, the `ERROR` node makes final the nodes completed
    /// before it: none of them can be preceded afterwards
    /// ([`CompletedMarker::precede`]).
    pub fn err_and_bump(&mut self, message: impl Into<String>) {
        self.error(message);
        if !self.at_eof() {
            let m = self.start();
            self.bump();
            m.complete(self, SyntaxKind::ERROR);
        }
    }

    /// Opens a marker whose node begins where the node at `begin` begins:
    /// the parent [`CompletedMarker::precede`] gives.
    fn start_at(&mut self, begin: u32) -> Marker {
        let mut m = self.start();
        m.begin = begin;
        if let Some(top) = self.open.pop() {
            let opened = OpenMarker::new(top.pos, begin, self.open.last());
            self.open.push(opened);
        }
        m
    }

    /// Whether the completed node whose marker's `Start` is event `pos` is
    /// the outermost node, built while it was open (the root, or its last
    /// wrapper), and can still be wrapped: no node beginning after it ends
    /// has completed, so its `Finish` is not built yet.
    fn wrappable(&self, pos: u32) -> bool {
        match self.wrappers.last() {
            Some(w) => w.pos == pos && w.kind.is_some() && w.end == u32::MAX,
            None => {
                matches!(
                    self.root,
                    Root::Built { pos: root, state: RootState::Done, .. } if root == pos
                ) && self.sink.open_nodes() > 0
            }
        }
    }

    /// Opens a node; see [`Marker`].
    pub fn start(&mut self) -> Marker {
        let pos = self.base + self.events.len() as u32;
        self.push_event(Event::Start {
            kind: None,
            forward_parent: None,
        });
        let opened = OpenMarker::new(pos, pos, self.open.last());
        let grew = push_counted(&mut self.open, opened);
        self.track_grew(grew);
        Marker {
            pos,
            begin: pos,
            child: None,
        }
    }

    /// Adds `set` to the recovery sets: tokens at which [`Parser::recover`]
    /// stops.
    pub fn push_recovery(&mut self, set: TokenSet) {
        let grew = push_counted(&mut self.recovery, set);
        self.track_grew(grew);
    }

    /// Removes the recovery set added last.
    pub fn pop_recovery(&mut self) {
        self.recovery.pop();
    }

    /// Whether the current token is in a recovery set, or is a separator
    /// (`NEWLINE`, `;`) or the end of the file.
    pub fn at_recovery(&mut self) -> bool {
        let k = self.current();
        matches!(
            k,
            SyntaxKind::EOF | SyntaxKind::NEWLINE | SyntaxKind::SEMICOLON
        ) || self.recovery.iter().any(|s| s.contains(k))
    }

    /// The recovery hook: reports `message`, then consumes tokens into one
    /// `ERROR` node until [`Parser::at_recovery`], or until a token that
    /// would close a bracket opened before recovery began (the closer of an
    /// enclosing construct, such as the `)` of the call whose argument was
    /// malformed), which is left for that construct. Brackets opened while
    /// skipping are skipped to their match, so a recovery set token inside
    /// them does not stop it. A closing token that closes no open bracket is
    /// skipped like any other. When the current token is already where
    /// recovery stops, it reports `message` and consumes nothing (and makes
    /// no empty `ERROR` node). Like any node that completes, the `ERROR`
    /// node it completes makes final the nodes completed before it: none
    /// of them can be preceded afterwards ([`CompletedMarker::precede`]).
    pub fn recover(&mut self, message: impl Into<String>) {
        self.error(message);
        let base = self.brackets.len();
        if self.recovery_stops(base) {
            return;
        }
        let m = self.start();
        loop {
            self.bump();
            if self.at_eof() || self.recovery_stops(base) {
                break;
            }
        }
        m.complete(self, SyntaxKind::ERROR);
    }

    /// Whether [`Parser::recover`], begun with `base` brackets open, stops
    /// before the current token.
    fn recovery_stops(&mut self, base: usize) -> bool {
        let k = self.current();
        (self.brackets.len() <= base && self.at_recovery())
            || self.closed_by(k).is_some_and(|i| i < base)
    }

    /// Enters one level of nesting; returns `false` (and reports it once at
    /// the limit) when the nesting is deeper than [`ParseConfig::max_depth`].
    /// Every `enter` that returns `true` must be matched by
    /// [`Parser::exit`].
    pub fn enter(&mut self) -> bool {
        if self.depth >= self.config.max_depth {
            if !self.depth_reported {
                self.depth_reported = true;
                self.error("nesting is too deep");
            }
            return false;
        }
        self.depth += 1;
        true
    }

    /// Leaves one level of nesting.
    pub fn exit(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// The current nesting depth.
    pub fn depth(&self) -> u32 {
        self.depth
    }

    /// The bytes the parser holds on the heap now, at allocated capacity:
    /// its event buffer (one event of at most 12 bytes per token, two per
    /// node and one per abandoned marker that was not the last event, since
    /// the last top-level node was built), its open markers, its log of
    /// preceded nodes, its record of the wrappers of the root (12 bytes per
    /// precede of the outermost node once built), its diagnostics (not
    /// their messages), its bracket stack, its recovery sets and its other
    /// scratch, and the part of the tree built so far (its elements; the
    /// tree's text is copied from the source when the parse finishes); not
    /// the lexer, nor the copy of the bracket stack a checkpoint makes when
    /// more than 24 brackets are open.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        self.events.capacity() * std::mem::size_of::<Event>()
            + self.open.capacity() * std::mem::size_of::<OpenMarker>()
            + self.links.capacity() * std::mem::size_of::<u32>()
            + self.wrappers.capacity() * std::mem::size_of::<Wrapper>()
            + self.kinds.capacity() * std::mem::size_of::<SyntaxKind>()
            + self.diagnostics.capacity() * std::mem::size_of::<Diagnostic>()
            + self.brackets.capacity() * std::mem::size_of::<Bracket>()
            + self.recovery.capacity() * std::mem::size_of::<TokenSet>()
            + self.sink.heap_bytes()
            + LIVE_BYTES
    }

    /// The most bytes [`Parser::heap_bytes`] has counted at once so far,
    /// both buffers counted while one grows by copying.
    /// [`Parser::finish_with_peak`] gives the figure for the whole parse,
    /// its finishing included.
    #[must_use]
    pub fn peak_heap_bytes(&self) -> usize {
        self.peak.max(self.heap_bytes())
    }

    /// Saves the whole state of the parser (lexer, events, diagnostics,
    /// brackets, last token, context, and which completed nodes may still
    /// be preceded). It allocates nothing unless the
    /// token looked at carries errors or more than 24 brackets are open
    /// (the lexer's own checkpoint must not allocate: [`crate::token`],
    /// item 9). While the checkpoint lives (until it is rewound to or
    /// dropped), the parser builds nothing into the tree.
    pub fn checkpoint(&self) -> ParserCheckpoint<S::Checkpoint> {
        ParserCheckpoint {
            lexer: self.src.checkpoint(),
            events: self.base + self.events.len() as u32,
            _live: Arc::clone(&self.live),
            diagnostics: self.diagnostics.len(),
            peeked: self.peeked.clone(),
            brackets: SavedBrackets::save(&self.brackets),
            links: self.links.len(),
            done_begin: self.done_begin,
            prev: self.prev,
            consumed_to: self.consumed_to,
            recovery: self.recovery.len(),
            depth: self.depth,
            depth_reported: self.depth_reported,
            eof_done: self.eof_done,
            ctx: self.ctx,
        }
    }

    /// Restores a state saved by [`Parser::checkpoint`]. Markers opened
    /// after the checkpoint must not be used again. Between the checkpoint
    /// and the rewind the grammar may precede nodes completed before the
    /// checkpoint (the rewind takes those parents away again), but must not
    /// complete or abandon markers opened before it: the rewind cannot
    /// give a consumed marker back.
    ///
    /// # Panics
    ///
    /// If `cp` was taken by another parser, before events it built.
    pub fn rewind(&mut self, cp: ParserCheckpoint<S::Checkpoint>) {
        assert!(
            cp.events >= self.base,
            "a checkpoint of another parser: its events are built already"
        );
        self.src.rewind(cp.lexer);
        // Forward parents given after the checkpoint to nodes before it
        // point into the events about to be dropped; a later event would
        // take their place.
        for &child in &self.links[cp.links..] {
            if child >= self.base
                && child < cp.events
                && let Event::Start { forward_parent, .. } =
                    &mut self.events[(child - self.base) as usize]
                && forward_parent.is_some_and(|d| child + d >= cp.events)
            {
                *forward_parent = None;
            }
        }
        self.links.truncate(cp.links);
        // The nodes completed after the checkpoint are forgotten, and with
        // them the nodes they made final.
        self.done_begin = cp.done_begin;
        // Wrappers given to the root after the checkpoint go with their
        // markers; nothing was built meanwhile, so none of them has ended.
        while self.wrappers.last().is_some_and(|w| w.pos >= cp.events) {
            self.wrappers.pop();
        }
        debug_assert!(self.wrappers_closed <= self.wrappers.len());
        self.events.truncate((cp.events - self.base) as usize);
        self.quiet = self.quiet.min(cp.events);
        self.bare = self.bare.min(cp.events);
        self.close_open(cp.events);
        self.diagnostics.truncate(cp.diagnostics);
        self.peeked = cp.peeked;
        let brackets = self.brackets.capacity();
        cp.brackets.restore(&mut self.brackets);
        if self.brackets.capacity() != brackets {
            self.track(0);
        }
        self.prev = cp.prev;
        self.consumed_to = cp.consumed_to;
        self.recovery.truncate(cp.recovery);
        self.depth = cp.depth;
        self.depth_reported = cp.depth_reported;
        self.eof_done = cp.eof_done;
        self.ctx = cp.ctx;
    }

    /// Runs `f` and then restores the state from before it: lookahead.
    pub fn probe<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let cp = self.checkpoint();
        let r = f(self);
        self.rewind(cp);
        r
    }

    /// Builds the tree. Text the grammar left unconsumed is added at the end
    /// of the root inside an `ERROR` node, with a diagnostic, followed by
    /// `EOF`; and when the grammar built no root or several, an `ERROR` root
    /// holds them. So the tree always holds the whole text, under one root.
    pub fn finish(self) -> Parse {
        self.finish_with_peak().0
    }

    /// [`Parser::finish`], and the most bytes the parse held at once, by
    /// the accounting of [`Parser::heap_bytes`], from the parser's creation
    /// to the finished tree: the buffers at their allocated capacity, both
    /// buffers while one grows by copying, the tree's text once copied, and
    /// the finished tree ([`GreenTree::heap_bytes`]). This is the figure the
    /// memory budget of the plan (at most 3 times the source) binds for the
    /// peak of a parse.
    pub fn finish_with_peak(mut self) -> (Parse, usize) {
        if !self.eof_done {
            // The events left in the buffer are what follows the built part.
            // When the outermost node is built and completed (the root, or
            // its last wrapper), it is the one element at the top level so
            // far, and the `Finish` events still to build of it and of the
            // nodes it holds (the root's, the wrappers') close it.
            let reopenable = match self.root {
                Root::Unbuilt => Some((0, 0)),
                Root::Built {
                    state: RootState::Done,
                    ..
                } if self.wrappers.last().is_none_or(|w| w.kind.is_some()) => Some((
                    self.sink.open_nodes() + self.wrappers.len() - self.wrappers_closed,
                    1,
                )),
                Root::Built { .. } => None,
            };
            self.track(self.events.len());
            let reopened = reopenable
                .is_some_and(|start| top_level(&self.events, start) == TopLevel::OneNode)
                && matches!(self.events.last(), Some(Event::Finish));
            if reopened {
                self.events.pop();
            }
            self.ctx = LexContext::Code;
            if !self.at_eof() {
                let range = self.current_range();
                let code = self.config.syntax_error;
                self.error_at(code, range, "unexpected text after the end of the grammar");
                let m = self.start();
                while !self.at_eof() {
                    self.bump();
                }
                m.complete(&mut self, SyntaxKind::ERROR);
            }
            self.bump();
            if reopened {
                self.push_event(Event::Finish);
            }
        }
        self.build_events(self.events.len(), None);
        // A built outermost marker that was abandoned or never completed is
        // the ERROR node that holds everything; close it.
        if let Root::Built { state, .. } = self.root
            && state != RootState::Done
        {
            let grew = self.sink.finish_node();
            self.track_grew(grew);
        }
        // The wrappers of the completed root go in front of it, in one
        // move; the outermost, never completed, makes no node.
        if self.wrappers.last().is_some_and(|w| w.kind.is_none()) {
            self.wrappers.pop();
        }
        if !self.wrappers.is_empty() {
            assert_eq!(
                self.wrappers_closed,
                self.wrappers.len(),
                "every completed wrapper of the root has ended"
            );
            let grew = self.sink.wrap_front(
                self.wrappers
                    .iter()
                    .map(|w| (w.kind.unwrap_or(SyntaxKind::ERROR), w.end)),
            );
            self.track_grew(grew);
        }
        // An ERROR root holds what the grammar left at the top level unless
        // that is exactly one node: no node at all (a grammar that opened
        // none leaves only `EOF`), several, or tokens beside a node.
        if !self.sink.one_root() {
            let grew = self.sink.wrap_all(SyntaxKind::ERROR);
            self.track_grew(grew);
        }
        debug_assert_eq!(self.sink.open_nodes(), 0);
        // Free the working buffers, shrink the tree's last chunk, and only
        // then copy the text: the peak is the finished tree.
        self.events = Vec::new();
        self.links = Vec::new();
        self.wrappers = Vec::new();
        self.open = Vec::new();
        self.kinds = Vec::new();
        self.brackets = Vec::new();
        self.recovery = Vec::new();
        let held = self.heap_bytes();
        let copied = self.sink.seal();
        self.peak = self.peak.max(held + copied);
        let text: Box<str> = self.src.text().into();
        self.peak = self.peak.max(self.heap_bytes() + text.len());
        let tree = std::mem::take(&mut self.sink).finish(text);
        let rest = self.diagnostics.capacity() * std::mem::size_of::<Diagnostic>() + LIVE_BYTES;
        self.peak = self.peak.max(tree.heap_bytes() + rest);
        (
            Parse {
                tree,
                diagnostics: self.diagnostics,
            },
            self.peak,
        )
    }
}

/// What the events build at the top level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TopLevel {
    /// Exactly one element, a node: the root.
    OneNode,
    /// No element, several, or one token.
    Other,
}

/// Whether the events build exactly one node at the top level, after
/// `start`: the depth and the number of top-level elements before them
/// (`(1, 1)` when they follow the open root, built already).
fn top_level(events: &[Event], start: (usize, usize)) -> TopLevel {
    // Resolve forward parents: a Start that is some other Start's forward
    // parent is opened together with it and is not top-level on its own.
    let mut is_forward = vec![false; events.len()];
    for (i, e) in events.iter().enumerate() {
        if let Event::Start {
            forward_parent: Some(d),
            ..
        } = e
            && let Some(f) = is_forward.get_mut(i + *d as usize)
        {
            *f = true;
        }
    }
    let (mut depth, mut count) = start;
    let mut tokens = 0usize;
    for (i, e) in events.iter().enumerate() {
        match e {
            Event::Start { kind: Some(_), .. } if !is_forward[i] => {
                let mut n = 1;
                let mut j = i;
                while let Event::Start {
                    forward_parent: Some(d),
                    ..
                } = events[j]
                {
                    j += d as usize;
                    if matches!(events[j], Event::Start { kind: Some(_), .. }) {
                        n += 1;
                    }
                }
                if depth == 0 {
                    count += 1;
                }
                depth += n;
            }
            Event::Start { .. } => {}
            Event::Finish => depth = depth.saturating_sub(1),
            Event::Token { .. } => {
                if depth == 0 {
                    count += 1;
                    tokens += 1;
                }
            }
        }
    }
    if count == 1 && tokens == 0 {
        TopLevel::OneNode
    } else {
        TopLevel::Other
    }
}

/// The wrappers of the root, as [`replay`] ends them.
struct Front<'a> {
    wrappers: &'a mut [Wrapper],
    /// How many have ended.
    closed: &'a mut usize,
}

/// Builds `events`, the first of which is event number `base`, into `sink`,
/// opening forward parents first; each takes its gap from the text after
/// the last token built. A `Start` at `root` (the open outermost marker) is
/// built as an `ERROR` node whose kind is set when the marker completes. A
/// `Finish` built while no node is open in the sink is the end of the next
/// wrapper of the root (a wrapper's `Start` is an abandoned one, and every
/// node inside it is closed before it ends). Returns the root's element, if
/// built, and the growth of what the sink holds. Linear in the number of
/// events: each event is visited once, a chain of forward parents by its
/// first node.
fn replay(
    events: &mut [Event],
    base: u32,
    text: &str,
    sink: &mut GreenSink,
    kinds: &mut Vec<SyntaxKind>,
    root: Option<u32>,
    front: Front<'_>,
) -> (Option<u32>, Option<usize>) {
    fn grew(a: Option<usize>, b: Option<usize>) -> Option<usize> {
        match (a, b) {
            (Some(x), Some(y)) => Some(x.max(y)),
            (x, None) => x,
            (None, y) => y,
        }
    }
    let tombstone = Event::Start {
        kind: None,
        forward_parent: None,
    };
    let mut built = None;
    let mut most = None;
    for i in 0..events.len() {
        match std::mem::replace(&mut events[i], tombstone) {
            Event::Start {
                kind,
                forward_parent,
            } => {
                // The root's `Start` is reached once, from its own place or
                // from the first node of its chain (a consumed `Start` reads
                // as an abandoned one afterwards).
                let mut opens_root = built.is_none() && root == Some(base + i as u32);
                kinds.extend(kind);
                let mut j = i;
                let mut fp = forward_parent;
                while let Some(d) = fp {
                    j += d as usize;
                    assert!(
                        j < events.len(),
                        "a forward parent lies past the events being built"
                    );
                    opens_root |= built.is_none() && root == Some(base + j as u32);
                    fp = match std::mem::replace(&mut events[j], tombstone) {
                        Event::Start {
                            kind,
                            forward_parent,
                        } => {
                            kinds.extend(kind);
                            forward_parent
                        }
                        _ => None,
                    };
                }
                if opens_root {
                    let (elem, g) = sink.start_node(SyntaxKind::ERROR);
                    built = Some(elem);
                    most = grew(most, g);
                }
                for k in kinds.drain(..).rev() {
                    most = grew(most, sink.start_node(k).1);
                }
            }
            Event::Finish if sink.open_nodes() == 0 => {
                let Some(w) = front.wrappers.get_mut(*front.closed) else {
                    panic!("a node finished with none open: markers completed out of order")
                };
                w.end = sink.len();
                *front.closed += 1;
                sink.front_closed();
            }
            Event::Finish => most = grew(most, sink.finish_node()),
            Event::Token { kind, start, end } => {
                let from = sink.covered() as usize;
                most = grew(
                    most,
                    sink.token(
                        kind,
                        &text[from..start as usize],
                        &text[start as usize..end as usize],
                    ),
                );
            }
        }
    }
    (built, most)
}
