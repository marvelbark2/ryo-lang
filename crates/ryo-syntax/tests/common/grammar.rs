//! A grammar-like driver of the parser core, for the memory tests and the
//! benches: it parses the text of a tree through [`ryo_syntax::parse::Parser`]
//! and rebuilds that tree the way a recursive-descent grammar would.
//!
//! The tokens come from [`Lexer`], a lexer double that hands the core the
//! tokens of the tree as the protocol of `ryo_syntax::token` says a lexer
//! does: no `NEWLINE` or `DOC` tokens (their text stays in the next token's
//! gap), header and body words as `LOWER`, the `{` of a hole with
//! `OPENS_HOLE` and the `>` that opens an element's content with
//! `OPENS_CONTENT`, error tokens with a `LexError`.
//!
//! The driver does what a real grammar does besides building the final
//! nodes, so that a measurement sees the working memory a grammar causes:
//!
//! - a node whose first child is a node is opened after that child, by
//!   [`CompletedMarker::precede`] (left-nested binary nodes, postfix chains,
//!   an item around its declaration, the root around its first item);
//! - every second node is wrapped in a speculative marker that is abandoned
//!   once the node is complete, which leaves an abandoned marker behind in
//!   the parser's events; every third preceded node is first preceded by a
//!   marker that is abandoned at once;
//! - the root's first child (node 2) is not wrapped ([`drive`]), so that it
//!   is the outermost marker while it is parsed: the core builds it while
//!   it is open, and the root, made by precede of it, is a wrapper the core
//!   puts in front of it at the end. [`drive_first_item_wrapped`] wraps it
//!   like any second node, so that the outermost marker is a speculative
//!   one and the root is built while open instead;
//! - every fifth node is looked ahead of with [`Parser::probe`] (one token
//!   inside a throwaway node), and every eighth child of the root is parsed
//!   twice: once inside a checkpoint that is then rewound, and again.
//!
//! None of this changes the tree, which must equal the tree the steps
//! describe; the tests check that.

use ryo_base::{FileId, SourceDb, TextRange, codes};
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::kinds::WordClass;
use ryo_syntax::parse::{CompletedMarker, ParseConfig, Parser};
use ryo_syntax::token::{LexContext, LexError, Token, TokenFlags, TokenSource};
use ryo_syntax::tree::{GreenTree, SyntaxNode};

/// One step of building a tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Opens a node.
    Start(K),
    /// Closes the innermost node.
    Finish,
    /// A token: its kind, the length of its gap and of its text.
    Tok(K, u32, u32),
}

fn range(start: usize, end: usize) -> TextRange {
    TextRange::new(start as u32, end as u32)
}

fn is_positional_word(kind: K) -> bool {
    matches!(kind.word_class(), Some(WordClass::Header | WordClass::Body))
}

/// A lexer double that replays the tokens of a tree.
#[derive(Clone, Debug)]
pub struct Lexer {
    text: String,
    tokens: Vec<Token>,
    at: usize,
}

impl Lexer {
    /// The tokens a lexer would read from `text`, whose tree `steps` builds.
    pub fn new(text: &str, steps: &[Step]) -> Lexer {
        // (node kind, index of its first TAG_END token, has END_TAG_START)
        let mut stack: Vec<(K, Option<usize>, bool)> = Vec::new();
        let mut tokens: Vec<Token> = Vec::new();
        let mut at = 0usize;
        let mut gap_start = 0usize;
        for step in steps {
            match *step {
                Step::Start(kind) => stack.push((kind, None, false)),
                Step::Finish => {
                    let (kind, tag_end, has_end_tag) = stack.pop().expect("balanced steps");
                    if kind == K::ELEMENT
                        && has_end_tag
                        && let Some(i) = tag_end
                    {
                        tokens[i].flags = TokenFlags::OPENS_CONTENT;
                    }
                }
                Step::Tok(kind, gap, len) => {
                    let start = at + gap as usize;
                    let end = start + len as usize;
                    at = end;
                    if matches!(kind, K::NEWLINE | K::DOC) {
                        continue;
                    }
                    let lexed = if is_positional_word(kind) {
                        K::LOWER
                    } else {
                        kind
                    };
                    let mut t = Token::new(lexed, range(gap_start, start), range(start, end));
                    match (kind, stack.last_mut()) {
                        (K::L_BRACE, Some((K::HOLE | K::TEMPLATE_HOLE, ..))) => {
                            t.flags = TokenFlags::OPENS_HOLE;
                        }
                        (K::TAG_END, Some((K::ELEMENT, first @ None, _))) => {
                            *first = Some(tokens.len());
                        }
                        (K::END_TAG_START, Some((K::ELEMENT, _, has_end_tag))) => {
                            *has_end_tag = true;
                        }
                        _ => {}
                    }
                    if kind == K::ERROR_TOKEN {
                        t.errors.push(LexError {
                            code: codes::SRC0002,
                            range: t.range,
                            message: "no token begins here".into(),
                        });
                    }
                    tokens.push(t);
                    gap_start = end;
                }
            }
        }
        assert_eq!(
            tokens.last().map(|t| t.kind),
            Some(K::EOF),
            "a tree ends with EOF"
        );
        Lexer {
            text: text.to_owned(),
            tokens,
            at: 0,
        }
    }
}

impl TokenSource for Lexer {
    type Checkpoint = usize;

    fn text(&self) -> &str {
        &self.text
    }

    fn next_token(&mut self, _ctx: LexContext) -> Token {
        match self.tokens.get(self.at) {
            Some(t) => {
                self.at += 1;
                t.clone()
            }
            None => {
                let end = range(self.text.len(), self.text.len());
                Token::new(K::EOF, end, end)
            }
        }
    }

    fn checkpoint(&self) -> usize {
        self.at
    }

    fn rewind(&mut self, checkpoint: usize) {
        self.at = checkpoint;
    }
}

/// The file the diagnostics of a driven parse name.
pub fn file() -> FileId {
    SourceDb::new().add("driven.ryo", "").expect("a file")
}

/// What the driver did besides building the tree's nodes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Nodes opened with [`CompletedMarker::precede`].
    pub preceded: usize,
    /// Markers abandoned (speculative ones, and precedes taken back).
    pub abandoned: usize,
    /// Lookaheads with [`Parser::probe`].
    pub probes: usize,
    /// Children of the root parsed inside a checkpoint and rewound.
    pub rewinds: usize,
}

struct Driver<'a> {
    p: Parser<Lexer>,
    text: &'a str,
    steps: &'a [Step],
    /// Nodes begun so far, which decides where the driver speculates.
    nodes: usize,
    /// Children of the root begun so far.
    items: usize,
    /// Whether the root's first child is wrapped in a speculative marker.
    wrap_first: bool,
    stats: Stats,
}

impl Driver<'_> {
    /// Parses the node whose `Start` is `steps[i]`, whose text begins at
    /// byte `at`; returns the completed node, the index after its `Finish`
    /// and the byte after its last token.
    fn node(&mut self, i: usize, at: usize, depth: u32) -> (CompletedMarker, usize, usize) {
        let Step::Start(kind) = self.steps[i] else {
            panic!("a node begins at step {i}")
        };
        self.nodes += 1;
        let n = self.nodes;
        if n.is_multiple_of(5) {
            self.stats.probes += 1;
            self.p.probe(|p| {
                let m = p.start();
                p.bump();
                let _ = m.complete(p, K::ERROR);
            });
        }
        let spec = (n.is_multiple_of(2) && (n != 2 || self.wrap_first)).then(|| self.p.start());
        let (m, mut i, mut at) = if let Some(Step::Start(_)) = self.steps.get(i + 1) {
            let (child, j, a) = self.node(i + 1, at, depth + 1);
            if n.is_multiple_of(3) {
                let tried = child.precede(&mut self.p);
                tried.abandon(&mut self.p);
                self.stats.abandoned += 1;
            }
            self.stats.preceded += 1;
            (child.precede(&mut self.p), j, a)
        } else {
            (self.p.start(), i + 1, at)
        };
        loop {
            match self.steps[i] {
                Step::Finish => break,
                Step::Start(_) => {
                    if depth == 0 {
                        self.items += 1;
                        if self.items.is_multiple_of(8) {
                            let cp = self.p.checkpoint();
                            let _ = self.node(i, at, depth + 1);
                            self.p.rewind(cp);
                            self.stats.rewinds += 1;
                        }
                    }
                    let (_, j, a) = self.node(i, at, depth + 1);
                    (i, at) = (j, a);
                }
                Step::Tok(..) => (i, at) = self.token(i, at, kind),
            }
        }
        let done = m.complete(&mut self.p, kind);
        if let Some(s) = spec {
            s.abandon(&mut self.p);
            self.stats.abandoned += 1;
        }
        (done, i + 1, at)
    }

    /// Consumes the token at `steps[i]` (and the doc comments after a
    /// `DOC`), inside a node of kind `parent`; returns the next step and
    /// byte.
    fn token(&mut self, i: usize, at: usize, parent: K) -> (usize, usize) {
        let Step::Tok(kind, gap, len) = self.steps[i] else {
            panic!("a token at step {i}")
        };
        let start = at + gap as usize;
        let at = start + len as usize;
        let p = &mut self.p;
        match kind {
            K::DOC => {
                let (mut run, mut end) = (1, at);
                while let Some(Step::Tok(K::DOC, g, l)) = self.steps.get(i + run) {
                    end += (*g + *l) as usize;
                    run += 1;
                }
                assert_eq!(p.bump_docs(), run, "the doc comments before byte {end}");
                return (i + run, end);
            }
            // The core consumes error tokens itself.
            K::ERROR_TOKEN => {}
            K::NEWLINE => {
                assert_eq!(p.current(), K::NEWLINE, "§2.9 ends the line at {start}");
                debug_assert_eq!(p.current_text(), &self.text[start..at]);
                p.bump();
            }
            _ => {
                let in_type = matches!(parent, K::TYPE_ARGS | K::TYPE_PARAMS);
                p.set_context(if in_type {
                    LexContext::Type
                } else {
                    LexContext::Code
                });
                let word = is_positional_word(kind);
                assert_eq!(
                    p.current(),
                    if word { K::LOWER } else { kind },
                    "the token at {start}"
                );
                debug_assert_eq!(p.current_text(), &self.text[start..at]);
                if word {
                    p.bump_remap(kind);
                } else if kind == K::L_BRACE && matches!(parent, K::MATCH_EXPR | K::HANDLER) {
                    p.bump_arms_brace();
                } else {
                    p.bump();
                }
            }
        }
        (i + 1, at)
    }
}

/// Parses `text`, whose tree `steps` builds, with `lexer` (made from the
/// same text and steps), and returns the parser before it finishes and what
/// the driver did. The driver allocates nothing of its own but its
/// recursion.
pub fn drive_with(lexer: Lexer, text: &str, steps: &[Step]) -> (Parser<Lexer>, Stats) {
    run(lexer, text, steps, false, false)
}

fn run(
    lexer: Lexer,
    text: &str,
    steps: &[Step],
    buffered: bool,
    wrap_first: bool,
) -> (Parser<Lexer>, Stats) {
    let mut d = Driver {
        p: Parser::new(lexer, file(), ParseConfig::new(codes::SRC0001)),
        text,
        steps,
        nodes: 0,
        items: 0,
        wrap_first,
        stats: Stats::default(),
    };
    // A checkpoint held for the whole parse keeps every event in the
    // parser's buffer until it finishes.
    let held = buffered.then(|| d.p.checkpoint());
    let (_, end, _) = d.node(0, 0, 0);
    assert_eq!(end, steps.len(), "the steps build one root");
    drop(held);
    (d.p, d.stats)
}

/// [`drive`] with a checkpoint held from the start to the end of the parse,
/// so that the parser builds nothing into the tree before it finishes: the
/// buffer of every event that building as it goes avoids.
pub fn drive_buffered(text: &str, steps: &[Step]) -> (Parser<Lexer>, Stats) {
    run(Lexer::new(text, steps), text, steps, true, false)
}

/// [`drive`] with the root's first child wrapped in a speculative marker
/// too, so that the core builds the root while it is open rather than as a
/// wrapper of the first item.
pub fn drive_first_item_wrapped(text: &str, steps: &[Step]) -> (Parser<Lexer>, Stats) {
    run(Lexer::new(text, steps), text, steps, false, true)
}

/// Parses `text`, whose tree `steps` builds, and returns the parser before
/// it finishes and what the driver did.
pub fn drive(text: &str, steps: &[Step]) -> (Parser<Lexer>, Stats) {
    drive_with(Lexer::new(text, steps), text, steps)
}

/// Asserts that two trees have the same text and the same elements, in
/// the same order with the same kinds and ranges.
pub fn assert_same_tree(found: &GreenTree, expected: &GreenTree) {
    assert_eq!(found.text(), expected.text(), "the trees' texts");
    assert_eq!(
        found.element_count(),
        expected.element_count(),
        "the trees' element counts"
    );
    let (a, b) = (
        SyntaxNode::new_root(found.clone()),
        SyntaxNode::new_root(expected.clone()),
    );
    for (i, (x, y)) in a.preorder().zip(b.preorder()).enumerate() {
        assert_eq!(x, y, "step {i} of the walk");
    }
}
