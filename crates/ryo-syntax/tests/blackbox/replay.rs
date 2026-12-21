//! The parser core builds a hand-built tree again from its tokens.
//!
//! A lexer double, [`Replay`], hands the parser core the tokens of a
//! hand-built tree as a lexer would (protocol of `ryo_syntax::token`): no
//! `NEWLINE` or `DOC` tokens, their text left in the next token's gap;
//! header and body words as `LOWER` (item 4, approved by ruling D-28); a
//! hole's `{` with `OPENS_HOLE` and a start tag's `>` with `OPENS_CONTENT`
//! (items 6 and 7); error tokens with a `LexError` (item 8). A driver plays
//! the grammar's part: it opens and closes the nodes of the tree, remaps
//! words, marks the braces of arms and asks for doc comments where an item
//! begins. Where the tree has a `NEWLINE`, the core must present one with
//! the same text (§2.9, all four clauses, as the fixtures place them), and
//! where it has `DOC` tokens the core must turn exactly those comments into
//! them (§2.3(2)). The tree the core finishes must equal the hand-built one,
//! element for element.

use ryo_base::{FileId, SourceDb, TextRange, codes};
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::kinds::WordClass;
use ryo_syntax::parse::{Marker, Parse, ParseConfig, Parser};
use ryo_syntax::token::{LexContext, LexError, Token, TokenFlags, TokenSource};
use ryo_syntax::tree::SyntaxNode;

use super::fixtures;
use super::generate::{Step, Stream, generate};
use super::support::Fixture;

fn range(start: usize, end: usize) -> TextRange {
    TextRange::new(start as u32, end as u32)
}

fn is_positional_word(kind: K) -> bool {
    matches!(kind.word_class(), Some(WordClass::Header | WordClass::Body))
}

/// A lexer that replays the tokens of a tree.
#[derive(Clone, Debug)]
pub struct Replay {
    text: String,
    tokens: Vec<Token>,
    at: usize,
}

impl Replay {
    /// The tokens a lexer would produce for the tree of `s`.
    pub fn new(s: &Stream) -> Replay {
        // (node kind, index of its first TAG_END token, has END_TAG_START)
        let mut stack: Vec<(K, Option<usize>, bool)> = Vec::new();
        let mut tokens: Vec<Token> = Vec::new();
        let mut at = 0usize;
        let mut gap_start = 0usize;
        for step in &s.steps {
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
                    let parent = stack.last_mut();
                    match (kind, parent) {
                        (K::L_BRACE, Some((K::HOLE | K::TEMPLATE_HOLE, ..))) => {
                            t.flags = TokenFlags::OPENS_HOLE
                        }
                        (K::TAG_END, Some((K::ELEMENT, first @ None, _))) => {
                            *first = Some(tokens.len())
                        }
                        (K::END_TAG_START, Some((K::ELEMENT, _, has_end_tag))) => {
                            *has_end_tag = true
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
        Replay {
            text: s.text.clone(),
            tokens,
            at: 0,
        }
    }
}

impl TokenSource for Replay {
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

fn file() -> FileId {
    SourceDb::new().add("replay.ryo", "").expect("a file")
}

/// Parses the tree of `s` again through the parser core; returns the parse
/// and the bytes the parser held just before finishing.
pub fn reparse(s: &Stream) -> (Parse, usize) {
    let mut p = Parser::new(Replay::new(s), file(), ParseConfig::new(codes::SRC0001));
    let mut open: Vec<(Marker, K)> = Vec::new();
    let steps = &s.steps;
    let mut at = 0usize;
    let mut i = 0usize;
    while i < steps.len() {
        match steps[i] {
            Step::Start(kind) => open.push((p.start(), kind)),
            Step::Finish => {
                let (m, kind) = open.pop().expect("balanced steps");
                let _ = m.complete(&mut p, kind);
            }
            Step::Tok(kind, gap, len) => {
                let start = at + gap as usize;
                let text = &s.text[start..start + len as usize];
                at = start + len as usize;
                let parent = open.last().map(|(_, k)| *k);
                match kind {
                    K::DOC => {
                        let mut run = 1;
                        while let Some(Step::Tok(K::DOC, g, l)) = steps.get(i + run) {
                            at += (*g + *l) as usize;
                            run += 1;
                        }
                        assert_eq!(
                            p.bump_docs(),
                            run,
                            "the doc comments before the item at {at}"
                        );
                        i += run;
                        continue;
                    }
                    // The core consumes error tokens itself.
                    K::ERROR_TOKEN => {}
                    K::NEWLINE => {
                        assert_eq!(
                            p.current(),
                            K::NEWLINE,
                            "§2.9 makes a NEWLINE at {start}, before {:?}",
                            &s.text[start..s.text.len().min(start + 20)]
                        );
                        assert_eq!(p.current_text(), text);
                        p.bump();
                    }
                    _ => {
                        let in_type = matches!(parent, Some(K::TYPE_ARGS | K::TYPE_PARAMS));
                        p.set_context(if in_type {
                            LexContext::Type
                        } else {
                            LexContext::Code
                        });
                        let word = is_positional_word(kind);
                        let found = p.current();
                        assert_eq!(
                            (found, p.current_text()),
                            (if word { K::LOWER } else { kind }, text),
                            "the token at {start} (no NEWLINE is expected before it)"
                        );
                        if word {
                            assert!(p.at_word(kind));
                            p.bump_remap(kind);
                        } else if kind == K::L_BRACE
                            && matches!(parent, Some(K::MATCH_EXPR | K::HANDLER))
                        {
                            p.bump_arms_brace();
                        } else {
                            p.bump();
                        }
                    }
                }
            }
        }
        i += 1;
    }
    assert!(open.is_empty());
    let held = p.heap_bytes();
    (p.finish(), held)
}

fn stream_of(f: &Fixture) -> Stream {
    let mut s = Stream::default();
    s.push(&f.elem());
    s
}

#[test]
fn the_parser_core_rebuilds_every_hand_built_tree() {
    for f in fixtures::all() {
        let s = stream_of(&f);
        let (parse, _) = reparse(&s);
        let built = f.root();
        assert_eq!(
            parse.syntax().debug_dump(),
            built.debug_dump(),
            "{}: the core's tree",
            f.name
        );
        let errors = built
            .tokens()
            .filter(|t| t.kind() == K::ERROR_TOKEN)
            .count();
        assert_eq!(
            parse.diagnostics.len(),
            errors,
            "{}: one diagnostic per error token",
            f.name
        );
    }
}

#[test]
fn the_parser_core_rebuilds_a_generated_tree() {
    let s = generate(256 * 1024, 5);
    let (parse, _) = reparse(&s);
    let built = SyntaxNode::new_root(s.build(true));
    assert_eq!(parse.syntax().debug_dump(), built.debug_dump());
    assert!(parse.diagnostics.is_empty());
}

#[test]
fn a_doc_comment_after_a_blank_line_or_a_plain_comment_documents_nothing() {
    // §2.3(2): a `///` comment is a DOC token only directly before an item;
    // read strictly, a blank line or a plain comment in between breaks it.
    for (src, docs) in [
        ("/// a\n/// b\nuse x\n", 2),
        ("/// a\n\nuse x\n", 0),
        ("/// a\n// plain\nuse x\n", 0),
        ("/// a\n\n/// b\nuse x\n", 1),
        ("  /// a\n  use x\n", 1),
        ("use y /// a\nuse x\n", 0),
    ] {
        let mut p = Parser::new(Words::new(src), file(), ParseConfig::new(codes::SRC0001));
        let root = p.start();
        if src.starts_with("use y") {
            p.bump_remap(K::USE_KW);
            p.bump();
            assert_eq!(p.current(), K::NEWLINE, "{src:?}");
            p.bump();
        }
        let item = p.start();
        assert_eq!(p.bump_docs(), docs, "{src:?}");
        assert_eq!(p.current_text(), "use", "{src:?}");
        p.bump_remap(K::USE_KW);
        assert_eq!(p.current(), K::LOWER);
        p.bump();
        let _ = item.complete(&mut p, K::ITEM);
        assert_eq!(p.current(), K::NEWLINE, "{src:?}");
        p.bump();
        assert!(p.at_eof());
        p.bump();
        let _ = root.complete(&mut p, K::PROGRAM);
        let parse = p.finish();
        assert_eq!(parse.syntax().print(), src);
        let found = parse
            .syntax()
            .tokens()
            .filter(|t| t.kind() == K::DOC)
            .count();
        assert_eq!(found, docs, "{src:?}: DOC tokens in the tree");
    }
}

/// A lexer double for texts of words and comments: every run of ASCII
/// letters is a `LOWER`; spaces, line terminators and `//` comments are
/// trivia.
#[derive(Clone, Debug)]
struct Words {
    text: String,
    tokens: Vec<Token>,
    at: usize,
}

impl Words {
    fn new(src: &str) -> Words {
        let b = src.as_bytes();
        let mut tokens = Vec::new();
        let (mut i, mut gap) = (0usize, 0usize);
        while i < b.len() {
            if b[i].is_ascii_alphabetic() {
                let start = i;
                while i < b.len() && b[i].is_ascii_alphabetic() {
                    i += 1;
                }
                tokens.push(Token::new(K::LOWER, range(gap, start), range(start, i)));
                gap = i;
            } else if b[i] == b'/' {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
        tokens.push(Token::new(
            K::EOF,
            range(gap, b.len()),
            range(b.len(), b.len()),
        ));
        Words {
            text: src.to_owned(),
            tokens,
            at: 0,
        }
    }
}

impl TokenSource for Words {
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
