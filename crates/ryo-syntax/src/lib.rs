//! The modal lexer, lossless syntax tree, parser, typed accessors and formatter (§2, §3; tasks T-FE-01 to T-FE-07).
//!
//! # Design note (T-FE-01, contract)
//!
//! This crate's contract with the rest of the compiler is four modules:
//!
//! - [`kinds`]: [`SyntaxKind`], one kind for each token of §2 and §3.1 and
//!   for each production of the grammar (the `G-*` rules of
//!   `spec/rules.json`), plus seven token kinds and three node kinds the
//!   grammar does not name (`EOF`, `ERROR_TOKEN`, the pieces of a string
//!   with holes; `ERROR`, `TEMPLATE`, `TEMPLATE_HOLE`). The six markup
//!   delimiters of §2.10 (`<`, `>`, `/>` and `</` of a tag, `<>` and `</>`
//!   of a fragment) are token kinds of their own, apart from the operators
//!   of §2.8 that share their text. The enumeration is generated from
//!   `kinds/syntax.desc` and checked in.
//! - [`tree`]: the lossless tree. A [`tree::GreenTree`] is immutable and
//!   shared; [`tree::SyntaxNode`] and [`tree::SyntaxToken`] are cursors with
//!   parent pointers, offsets and stable identity ([`tree::NodeId`]).
//! - [`ast`]: typed accessors generated from the same description, one type
//!   for every production of §3.
//! - [`token`] and [`parse`]: the interface by which the parser pulls tokens
//!   from the modal lexer (T-FE-02) in a context it chooses, and the parser
//!   core (markers, events, lookahead, recovery, §2.9) that the grammar
//!   tasks (T-FE-03 to T-FE-06) build on.
//!
//! Its consumers are the Syntax lane (lexer, grammar, formatter, which
//! build trees), the Semantics lane (name resolution and checking, which
//! read trees through [`ast`] and key side tables by [`tree::NodeId`]) and
//! the Tools lane (the language server and tools, which need offsets,
//! trivia and printing). Spans and diagnostics are those of `ryo-base`.
//!
//! ## The tree
//!
//! The text of a file and one 32-bit word per token or node, in pre-order:
//!
//! - a token word holds the kind (8 bits), the text length (12 bits) and
//!   the length of the trivia stored before the token, its *gap* (11 bits);
//! - a node word holds the kind (8 bits, counted from the first node kind)
//!   and the number of elements in its subtree (23 bits);
//! - a length or count that does not fit is kept in a side table;
//! - one running offset is kept every 32 elements, so a position costs at
//!   most 31 additions, and walking children keeps offsets incrementally;
//! - the words are stored in chunks of 4096, each with its offsets, so a
//!   tree grows without copying what it holds (see below).
//!
//! Cursors ([`tree::SyntaxNode`]) allocate one shared record per node they
//! visit, which holds its parent's record; [`tree::SyntaxNode::parent`]
//! returns a new handle rather than a reference into the cursor, so that
//! the record can change without changing the API. A tree is as deep as
//! its longest left-nested chain (`a + a + … + a`), which no nesting limit
//! bounds, so a cursor releases its chain of parents in a loop, not by
//! recursion. [`tree::SyntaxNode::preorder`] walks the packed elements without
//! cursors (about 750 MiB/s of the hand-written corpus in a release build,
//! against about 85 MiB/s for a walk through cursors), and the `tree` bench
//! fails below 100 MiB/s, so whole-tree readers such as the formatter use it.
//! The bench times the walk after two seconds of walking: timed at once,
//! straight after the benchmarks before it, it read about 455 MiB/s in
//! every run, a slow start that warming up removes, not other load.
//!
//! Every byte of the text is in exactly one gap or one token's text, so
//! printing a tree reproduces the text byte for byte; the trivia at the end
//! of a file is the gap of `EOF`. A gap is split by rule into the trailing
//! trivia of the token before (the part on the line where that token ends:
//! up to the gap's first line terminator, and nothing after a `NEWLINE`)
//! and the leading trivia of the token after (see [`tree`]).
//!
//! Productions whose node would only ever wrap a single child are not
//! nodes when they do: `a` is one `LOWER` token, not a chain of a dozen
//! expression levels, and `int` is one token, not a type node around a type
//! name around a built-in. A level with an operator is a node, left-nested
//! one per operator (§3.10). This keeps the tree of typical code within the
//! memory budget of 3 times its text. A tree holds the text, 4 bytes per
//! element, 4 per 32 elements, 32 bytes per chunk of 4096 elements and a
//! constant header (see [`tree::GreenTree::heap_bytes`]): about
//! 1 + 4.125 × elements ÷ bytes times its text, within budget while the
//! text averages at least about 2.06 bytes per element.
//!
//! ## Memory of a parse (ruling D-27)
//!
//! The budget binds the peak of building a tree from source, the parser's
//! working memory included (events, open markers, abandoned markers, stacks,
//! the tree being built), and the tree left afterwards, on typical program
//! text. Two choices keep the peak at about the size of the tree:
//!
//! - **The tree grows in chunks** of 4096 elements, so it never holds an
//!   old and a new copy of its elements at once (only the first chunk grows
//!   by doubling, from 64 elements, and the last is shrunk to fit at the
//!   end). The parser builds elements only; the text is copied from the
//!   source once, after the working buffers are freed.
//! - **The parser builds as it goes** ([`parse`], "Building as it goes"):
//!   when a node completes, the events before it and before every open
//!   marker but the outermost are built into the tree and dropped, so the
//!   event buffer holds about one top-level item. The outermost marker is
//!   built as an open node whose kind is set when it completes. Nothing is
//!   built while a checkpoint lives, so a rewind or a probe sees and
//!   restores exactly the events it would without building; the node just
//!   completed stays in the buffer, so precede works as before; and a
//!   build stops short of any node whose parent (from precede) is not
//!   built yet. The outermost node, built while open, can still be
//!   preceded once it completes (the root around its first item, an
//!   expression with no root marker): precede gives it a wrapper, which
//!   the core builds under as under an open root and puts in front of the
//!   tree in one move when the parse finishes. Each event is built once, a
//!   chain of precede is opened from its first node, and a chain of
//!   wrappers costs constant time per link and one move at the end, so
//!   building is linear and precede stays O(1).
//!   Deciding what to build after a `complete` takes constant time when
//!   nothing can be built (the point is bounded by where the open markers
//!   begin, which each marker records as it opens), and otherwise a scan
//!   of the log of preceded nodes still in the buffer, which the build
//!   then empties of all but the newest: a chain of 200,000 operators under
//!   an open root, or of 100,000 with no root marker, parses in linear time
//!   (`tests/parser_core.rs`). The grammar's one new duty: a completed node
//!   can be preceded only until a node that begins after it ends completes
//!   (an `ERROR` node of recovery included), at every depth, whether or not
//!   the core has built it; the core checks it for every node in constant
//!   time (one maximum per `complete`, one comparison per precede) and
//!   panics with the same message at any depth. Wrapping the node just
//!   completed is always allowed, whether or not the core has built it.
//!
//! Measured by the crate's exact accounting of every buffer at allocated
//! capacity ([`parse::Parser::finish_with_peak`]), with a grammar-like
//! driver that precedes nodes, abandons speculative markers, probes and
//! rewinds (`tests/common/grammar.rs`), once with the root made around the
//! first item (a wrapper of the item the core built while open) and once
//! with the root itself built while open: on the black-box corpus of 2 MiB
//! (2.1 bytes per element) a parse peaks at 2.944 times its text and leaves
//! a tree of 2.944 times, either way; on the hand-written corpus (64 copies
//! of every declaration, 2.6 bytes per element), 2.593 and 2.593 times. A
//! checkpoint held for the whole parse keeps every event to the end, as the
//! core did before: with the same driver that peaks at 18.2 and 12.1 times.
//! A counting allocator (outside the repository: the crate forbids
//! `unsafe`, in its tests too) agreed with the accounting within 192 bytes
//! on both corpora.
//! The source text the lexer holds is what the figures are measured
//! against, not part of them: at the end of a parse the tree's copy of the
//! text and the source exist together. The bound holds while the grammar
//! keeps no checkpoint, and no marker but the outermost, open from one
//! top-level item to the next: the core then keeps every event since, as
//! it did before (the 18.2 and 12.1 times above). With no outermost marker
//! at all (several top-level nodes, nothing around them), nothing is built
//! before the parse finishes.
//!
//! Densely written text is outside the budget by arithmetic, not by the
//! design: a lossless tree needs a word per token, so at 1 + 4.125 ×
//! elements ÷ bytes, text that averages fewer than about 2.06 bytes per
//! element cannot fit in 3 times. The generated dense corpus averages 1.68
//! bytes per element (3.46 times, tree and peak alike), and one-character
//! names with every call a node average 0.78 (6.3 times). Only a different
//! encoding (several small tokens to a word) would change that; the tests
//! report these figures without asserting them.
//!
//! Single small declarations are not the measure, but they show the
//! headroom: fixed costs dominate a file of a few dozen bytes (the tree's
//! header and chunk table, the first chunk's room of 64 elements, the event
//! buffer's growth by doubling, both copies counted while it grows), so the
//! hand-written declarations (33 to 201 bytes) peak at 4.7 to 30.1 times
//! their text (872 to 2840 bytes) and leave trees of 2.95 to 7.2 times (2.2
//! to 3.7 times without the fixed costs). A file of a few hundred bytes is
//! within a few KiB in absolute terms.
//!
//! ## Rejected alternatives
//!
//! - **Building the tree straight from markers**, a node word written at
//!   `start` and a word inserted before the child at precede. Inserting
//!   into a packed pre-order array moves the whole subtree, so a
//!   left-nested chain (`a + a + … + a`) costs quadratic time; a gap buffer
//!   or links would give up the packed array the cursors read.
//! - **A post-order build converted to pre-order at the end.** Precede is
//!   free in post-order, but the conversion needs a second array of every
//!   element, about 4 bytes per element over the tree at the peak.
//! - **A denser event encoding over the whole file.** Even 4 bytes per event
//!   adds at least 1.9 times the text on the black-box corpus (one event
//!   per element, a second per node) to a tree of 2.94 times; no encoding
//!   of a whole-file buffer fits in 3 times.
//! - **Contiguous elements grown by doubling.** Growing copies, holding the
//!   old and the new array at once (up to 3 times the elements); reserving
//!   needs the element count before parsing.
//!
//! - **A tree of reference-counted nodes with deduplicated tokens** (the
//!   `rowan` design). It shares identical subtrees and supports incremental
//!   edits, but costs one allocation and about 40 bytes per node and 24 per
//!   token, several times the budget of 3 times the source, and nothing in
//!   1.0 edits trees in place. The packed array keeps the cursor interface,
//!   so a later change of representation does not change [`tree`]'s API.
//! - **Every production a node.** Uniform, but a literal expression would
//!   be a chain of about thirteen nodes (§3.6), far over budget, and
//!   consumers would skip the chain anyway. The typed enums flatten it.
//! - **Trivia as tokens of their own.** Simpler printing, but it doubles the
//!   element count of typical code, and the plan stores trivia with the
//!   token that follows it.
//! - **A lexer that decides `NEWLINE` and `DOC`.** §2.9 depends on the
//!   innermost bracket and on whether a `>` closed a type, which only the
//!   parser knows; the lexer reports line terminators as trivia and the
//!   parser core decides ([`parse`]).
//! - **Generating the kinds and accessors in a build script.** That hides
//!   the code from review and from tools and costs every build; the
//!   generated files are checked in, and a test fails when they are stale.
//! - **One error slot per token** (`Option<Box<LexError>>`). Smaller, but a
//!   string with two bad escapes could report only one, against §29.1(3);
//!   [`token::Token::errors`] is a list, empty and unallocated for a
//!   well-formed token.
//! - **A `?` that stands alone where a type is read**, so that `label?.{`
//!   splits. §2.8(1) names only `>` (and `<` in operand position) as
//!   exceptions to the longest match, so the reading that accepts fewer
//!   programs is kept: `?.` and `??` are single tokens in a type too (see
//!   [`token`], item 5), pending a decision on the specification.
//! - **An owned, typed AST in the style of the 0.1 compiler** (strings and
//!   boxes per node, side tables keyed by an id in each node). It loses
//!   trivia, so the formatter and the language server could not use it, and
//!   it duplicates the text; the typed views over the tree replace it, and
//!   [`tree::NodeId`] replaces the id.
#![forbid(unsafe_code)]

pub mod ast;
pub mod fmt;
pub mod r#gen;
pub mod kinds;
pub mod lex;
pub mod parse;
pub mod token;
pub mod tree;

pub use kinds::{SyntaxKind, TokenSet};
