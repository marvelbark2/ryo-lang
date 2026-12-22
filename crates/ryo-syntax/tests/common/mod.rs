//! Shared test support: building green trees by hand from a source text and
//! a shape written as nested kinds.
//!
//! A shape is a sequence of token kinds and nodes `KIND[ … ]`, separated by
//! white space, for example `PROGRAM[ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER]]]
//! NEWLINE EOF]`. [`build`] walks the shape and reads each token from the
//! source in turn, by its kind: the trivia before it becomes its gap. A
//! `NEWLINE` takes the next line terminator (and the trivia before it), a
//! `DOC` the next `///` comment, `EOF` the trivia left at the end. The
//! kinds of markup text and of the inside of a string take no gap.

#![allow(dead_code)]

pub mod check;
pub mod decls;
pub mod grammar;
pub mod texts;

use ryo_syntax::SyntaxKind;
use ryo_syntax::tree::{GreenBuilder, GreenTree, SyntaxNode};

/// A cursor over the source that reads one token of a given kind at a time.
pub struct Reader<'a> {
    pub text: &'a str,
    pub pos: usize,
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

impl<'a> Reader<'a> {
    pub fn new(text: &'a str) -> Reader<'a> {
        Reader { text, pos: 0 }
    }

    fn bytes(&self) -> &'a [u8] {
        self.text.as_bytes()
    }

    /// The end of the trivia from `from`; stops before a `///` comment when
    /// `stop_at_doc`, and after the first line terminator when `stop_at_line`.
    fn trivia_end(&self, from: usize, stop_at_doc: bool) -> usize {
        let b = self.bytes();
        let mut i = from;
        loop {
            match b.get(i) {
                Some(b' ' | b'\t' | b'\n') => i += 1,
                Some(b'\r') if b.get(i + 1) == Some(&b'\n') => i += 2,
                Some(b'/') if b.get(i + 1) == Some(&b'/') => {
                    if stop_at_doc && b.get(i + 2) == Some(&b'/') {
                        return i;
                    }
                    while i < b.len() && b[i] != b'\n' && b[i] != b'\r' {
                        i += 1;
                    }
                }
                _ => return i,
            }
        }
    }

    /// Reads the next token of `kind`: its gap and its text.
    pub fn read(&mut self, kind: SyntaxKind) -> (&'a str, &'a str) {
        use SyntaxKind as K;
        let b = self.bytes();
        let start = self.pos;
        let no_gap = matches!(
            kind,
            K::TEXT | K::RAW_TEXT | K::STRING_PART | K::STRING_END | K::COMMENT
        );
        let (gap_end, end) = match kind {
            K::NEWLINE => {
                let mut i = start;
                loop {
                    match b.get(i) {
                        Some(b' ' | b'\t') => i += 1,
                        Some(b'/') if b.get(i + 1) == Some(&b'/') => {
                            while i < b.len() && b[i] != b'\n' && b[i] != b'\r' {
                                i += 1;
                            }
                        }
                        Some(b'\n') => break (i, i + 1),
                        Some(b'\r') if b.get(i + 1) == Some(&b'\n') => break (i, i + 2),
                        other => panic!(
                            "NEWLINE expected at {i}, found {other:?} in {:?}",
                            self.rest()
                        ),
                    }
                }
            }
            K::DOC => {
                let g = self.trivia_end(start, true);
                assert!(
                    self.text[g..].starts_with("///"),
                    "DOC expected at {g}: {:?}",
                    &self.text[g..]
                );
                let mut e = g;
                while e < b.len() && b[e] != b'\n' && b[e] != b'\r' {
                    e += 1;
                }
                (g, e)
            }
            K::EOF => {
                let g = self.trivia_end(start, false);
                assert_eq!(g, b.len(), "text left before EOF: {:?}", &self.text[g..]);
                (g, g)
            }
            _ => {
                let g = if no_gap {
                    start
                } else {
                    self.trivia_end(start, false)
                };
                (g, g + self.token_len(kind, g))
            }
        };
        self.pos = end;
        (&self.text[start..gap_end], &self.text[gap_end..end])
    }

    fn rest(&self) -> &'a str {
        &self.text[self.pos..self.text.len().min(self.pos + 40)]
    }

    fn token_len(&self, kind: SyntaxKind, at: usize) -> usize {
        use SyntaxKind as K;
        let b = &self.bytes()[at..];
        let s = &self.text[at..];
        let run = |from: usize, ok: &dyn Fn(u8) -> bool| {
            from + b[from..].iter().take_while(|c| ok(**c)).count()
        };
        let quoted = |open: usize, q: u8| {
            let mut i = open;
            while i < b.len() && b[i] != q {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            assert!(i < b.len(), "unterminated literal at {at}");
            i + 1
        };
        let n = if let Some(text) = kind.fixed_text() {
            assert!(
                s.starts_with(text),
                "{kind:?} expected at {at}, found {:?}",
                &s[..s.len().min(20)]
            );
            text.len()
        } else {
            match kind {
                K::LOWER | K::UPPER => run(0, &is_ident),
                K::INT => run(0, &is_ident),
                K::DECIMAL | K::FLOAT | K::DURATION | K::SIZE => {
                    let mut i = run(0, &|c| c.is_ascii_digit() || c == b'_');
                    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
                        i = run(i + 1, &|c| c.is_ascii_digit() || c == b'_');
                    }
                    // An exponent, with its sign, is a FLOAT's alone.
                    if kind == K::FLOAT && matches!(b.get(i), Some(b'e' | b'E')) {
                        let sign = matches!(b.get(i + 1), Some(b'+' | b'-'));
                        let digits = i + 1 + usize::from(sign);
                        i = run(digits, &|c| c.is_ascii_digit() || c == b'_');
                    }
                    run(i, &|c| c.is_ascii_alphabetic())
                }
                K::STRING => quoted(1, b'"'),
                // §2.7: a raw string has no escapes.
                K::RAW_STRING => {
                    let end = s[1..].find('\'');
                    end.unwrap_or_else(|| panic!("unterminated literal at {at}")) + 2
                }
                K::SQL | K::REGEX | K::CRON | K::SH => {
                    let open = s.find('"').expect("prefixed literal") + 1;
                    quoted(open, b'"')
                }
                K::STRING_START => 1,
                K::SQL_START => 4,
                K::SH_START => 3,
                K::STRING_PART => {
                    let mut i = 0;
                    while i < b.len() && b[i] != b'{' && b[i] != b'"' {
                        i += match b[i] {
                            // The braces of `\u{…}` open no hole.
                            b'\\' if b.get(i + 1) == Some(&b'u') => 3,
                            b'\\' => 2,
                            _ => 1,
                        };
                    }
                    i
                }
                K::STRING_END => 1,
                // §2.7: a path is written in double quotes.
                K::PATH => quoted(1, b'"'),
                K::HTML_NAME => run(1, &|c| c.is_ascii_alphanumeric() || c == b'-'),
                K::ATTR_NAME => run(1, &|c| c.is_ascii_alphanumeric() || b"_:@.-".contains(&c)),
                K::TEXT => {
                    let mut i = 0;
                    while i < b.len() && b[i] != b'<' && b[i] != b'{' {
                        i += if b[i..].starts_with(b"\\{") { 2 } else { 1 };
                    }
                    i
                }
                K::RAW_TEXT => ["</script", "</style"]
                    .iter()
                    .filter_map(|end| s.to_ascii_lowercase().find(end))
                    .min()
                    .expect("raw text ends"),
                K::COMMENT => s.find("-->").expect("comment ends") + 3,
                K::ERROR_TOKEN => 1,
                other => panic!("the reader cannot read {other:?}"),
            }
        };
        assert!(n > 0, "empty {kind:?} at {at}");
        n
    }
}

/// Builds the tree of `shape` over `text`, which the shape must cover.
pub fn build(text: &str, shape: &str) -> GreenTree {
    let mut builder = GreenBuilder::new();
    build_into(&mut builder, &mut Reader::new(text), shape);
    builder.finish()
}

/// Adds the elements of `shape` to `builder`, reading tokens from `reader`.
pub fn build_into(builder: &mut GreenBuilder, reader: &mut Reader<'_>, shape: &str) {
    let mut word = String::new();
    let flush =
        |word: &mut String, builder: &mut GreenBuilder, reader: &mut Reader<'_>, open: bool| {
            if word.is_empty() {
                return;
            }
            let kind = SyntaxKind::from_name(word).unwrap_or_else(|| panic!("no kind {word}"));
            if open {
                builder.start_node(kind);
            } else {
                let (gap, text) = reader.read(kind);
                builder.token(kind, gap, text);
            }
            word.clear();
        };
    for c in shape.chars() {
        match c {
            '[' => flush(&mut word, builder, reader, true),
            ']' => {
                flush(&mut word, builder, reader, false);
                builder.finish_node();
            }
            c if c.is_whitespace() => flush(&mut word, builder, reader, false),
            c => word.push(c),
        }
    }
    flush(&mut word, builder, reader, false);
}

/// The root of the tree of `shape` over `text`, after checking that it
/// prints `text` back.
pub fn root(text: &str, shape: &str) -> SyntaxNode {
    let tree = build(text, shape);
    let root = SyntaxNode::new_root(tree);
    assert_eq!(root.print(), text, "printing reproduces the text");
    assert_eq!(root.full_text(), text);
    root
}

/// The shape of a tree, in the notation [`build`] reads.
pub fn shape_of(node: &SyntaxNode) -> String {
    let mut out = format!("{:?}[", node.kind());
    let mut first = true;
    for c in node.children_with_tokens() {
        if !first {
            out.push(' ');
        }
        first = false;
        match c {
            ryo_syntax::tree::SyntaxElement::Node(n) => out.push_str(&shape_of(&n)),
            ryo_syntax::tree::SyntaxElement::Token(t) => out.push_str(t.kind().name()),
        }
    }
    out.push(']');
    out
}

/// One step of building a tree, recorded so that a tree can be rebuilt
/// without reading the shape again (for the bench and the memory test).
#[derive(Clone, Debug)]
pub enum Step {
    Start(SyntaxKind),
    Finish,
    Token(SyntaxKind, std::ops::Range<usize>, std::ops::Range<usize>),
}

/// The steps that build the tree of `shape` over `text`.
pub fn steps(text: &str, shape: &str) -> Vec<Step> {
    let mut reader = Reader::new(text);
    let mut out = Vec::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut Vec<Step>, reader: &mut Reader<'_>, open: bool| {
        if word.is_empty() {
            return;
        }
        let kind = SyntaxKind::from_name(word).unwrap_or_else(|| panic!("no kind {word}"));
        if open {
            out.push(Step::Start(kind));
        } else {
            let before = reader.pos;
            let (gap, tok) = reader.read(kind);
            let g = before..before + gap.len();
            out.push(Step::Token(kind, g.clone(), g.end..g.end + tok.len()));
        }
        word.clear();
    };
    for c in shape.chars() {
        match c {
            '[' => flush(&mut word, &mut out, &mut reader, true),
            ']' => {
                flush(&mut word, &mut out, &mut reader, false);
                out.push(Step::Finish);
            }
            c if c.is_whitespace() => flush(&mut word, &mut out, &mut reader, false),
            c => word.push(c),
        }
    }
    flush(&mut word, &mut out, &mut reader, false);
    out
}

/// Replays `steps` over `text` into `builder`.
pub fn replay(builder: &mut GreenBuilder, text: &str, steps: &[Step]) {
    for s in steps {
        match s {
            Step::Start(k) => builder.start_node(*k),
            Step::Finish => builder.finish_node(),
            Step::Token(k, gap, tok) => builder.token(*k, &text[gap.clone()], &text[tok.clone()]),
        }
    }
}

/// The text and steps of the corpus: every declaration of [`decls::DECLS`],
/// the whole file repeated `copies` times as one program.
pub fn corpus(copies: usize) -> (String, Vec<Step>) {
    let (one, shape) = decls::all_in_one();
    let inner = shape
        .strip_prefix("PROGRAM[")
        .and_then(|s| s.strip_suffix("EOF]"))
        .expect("program shape");
    let mut text = String::new();
    let mut big = String::from("PROGRAM[");
    for i in 0..copies {
        if i > 0 {
            text.push('\n');
        }
        text.push_str(&one);
        big.push_str(inner);
    }
    big.push_str("EOF]");
    let steps = steps(&text, &big);
    (text, steps)
}

/// `steps` in the form [`grammar`] drives the parser core with.
pub fn grammar_steps(steps: &[Step]) -> Vec<grammar::Step> {
    steps
        .iter()
        .map(|s| match s {
            Step::Start(k) => grammar::Step::Start(*k),
            Step::Finish => grammar::Step::Finish,
            Step::Token(k, gap, tok) => grammar::Step::Tok(*k, gap.len() as u32, tok.len() as u32),
        })
        .collect()
}
