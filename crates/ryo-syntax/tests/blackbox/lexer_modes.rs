//! The lexer interface can express every mode switch of §2.2 (plan T-FE-01:
//! "the lexer interface the parser drives (modal, per §2.2)"; brief: "the
//! modal lexer is pulled by the parser ... the contract fixes the
//! interface"). A test double, [`ModalLexer`], implements [`TokenSource`]
//! from the specification (§2.2–§2.10) and the interface's protocol; each
//! test drives it through the parser core, choosing contexts as a grammar
//! would, and checks the tokens, flags, brackets and the finished tree.
//!
//! | Switch | Test |
//! |---|---|
//! | Code → String at `"`, `sql"`, `sh"`; String → Code at a hole's `{`, back at its `}`; String → Code at the closing `"`; strings nested in holes | `strings_switch_to_code_in_holes_and_back` |
//! | Code → Raw text for `'…'`, `re"…"`, `cron"…"` (one token each, braces no holes) | `tagged_and_raw_literals` |
//! | Code → Tag at `<` + letter in operand position only; Code → Text at `<>` | `the_context_decides_between_markup_and_comparison`, `void_self_closing_fragment_and_comment` |
//! | Tag → String (attribute value), Tag → Code (attribute hole) and back | `markup_text_holes_and_nested_elements` |
//! | Tag → Text at `>`; Tag → Raw text at `>` of `script`/`style`; Tag → enclosing mode at `/>`, at `>` of a void element, at `>` of an end tag; Tag → the text around it at `>` of the end tag of a void element | `markup_text_holes_and_nested_elements`, `void_self_closing_fragment_and_comment`, `raw_text_for_script_and_style`, `the_end_tag_of_a_void_element_leaves_the_text_open` |
//! | Text → Tag at `<` + letter and at `</`; Text → Text at `<>`; Text → enclosing at `</>`; Text → Code at `{`, back at `}`; markup in a hole | `markup_text_holes_and_nested_elements`, `void_self_closing_fragment_and_comment` |
//! | Raw text → Tag at `</script`, `</style`, whatever the case | `raw_text_for_script_and_style` |
//! | Code, type context: `>` alone (§2.8(1)); `?.` and `??` by longest match, as §2.8(1) names no exception for them | `the_type_context_splits_operators_where_a_type_ends` |
//! | Code, path context: a `"` begins a `PATH` (§2.7), well formed or not | `the_path_context_reads_a_path`, `a_malformed_path_is_one_path_token_with_an_error` |
//! | Comments in code mode only (§2.3) | `comments_exist_in_code_mode_only` |
//! | Rewinding restores the mode stack | `rewinding_restores_the_modes` |
//! | Error tokens and errors in tokens | `lexical_errors_are_reported_when_consumed` |
//!
//! It also checks the four clauses of §2.9 against the core's pure
//! decision, [`ends_statement`].

#![allow(dead_code)]

use ryo_base::{FileId, SourceDb, TextRange, codes};
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::ast::{self, AstNode, TemplatePart};
use ryo_syntax::kinds::{KindClass, TokenClass};
use ryo_syntax::parse::{Before, Bracket, Marker, Parse, ParseConfig, Parser, ends_statement};
use ryo_syntax::token::{LexContext, LexError, Token, TokenFlags, TokenSource};

const C: LexContext = LexContext::Code;
const O: LexContext = LexContext::Operand;
const T: LexContext = LexContext::Type;
const P: LexContext = LexContext::Path;

// ── The test double ─────────────────────────────────────────────────────────

/// A mode on the lexer's stack; code mode at top level is the empty stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Code mode inside a hole; `braces` counts the `{` opened inside it.
    Hole { braces: u32 },
    /// Between the quotes of a literal with holes.
    Str,
    /// Inside a tag; `name` once its name is read.
    Tag { end: bool, name: Option<String> },
    /// The content of an element or fragment.
    Text,
    /// The content of `script` or `style`, ending at `</name`.
    Raw { name: String },
}

/// The void elements of §2.10.
const VOID: [&str; 13] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr",
];

/// The operators of §2.8 that code mode reads by longest match, longest
/// first (`{`, `}` and `_` are read apart).
const OPERATORS: [&str; 38] = [
    "..<", "...", "==", "!=", "<=", ">=", "&&", "||", "??", "?.", "..", ".{", "+=", "-=", "*=",
    "/=", "%=", "=>", "->", "+", "-", "*", "/", "%", "<", ">", "!", "?", ".", "=", ":", ",", ";",
    "|", "(", ")", "[", "]",
];

fn punct(text: &str) -> K {
    K::all()
        .iter()
        .copied()
        .find(|k| k.class() == KindClass::Token(TokenClass::Punct) && k.fixed_text() == Some(text))
        .unwrap_or_else(|| panic!("no punctuation {text:?}"))
}

/// A modal lexer written from §2 and the protocol of `ryo_syntax::token`.
#[derive(Clone, Debug)]
pub struct ModalLexer {
    text: String,
    pos: usize,
    modes: Vec<Mode>,
}

impl ModalLexer {
    /// A lexer at the start of `text`.
    pub fn new(text: &str) -> ModalLexer {
        ModalLexer {
            text: text.to_owned(),
            pos: 0,
            modes: Vec::new(),
        }
    }

    fn rest(&self) -> &str {
        &self.text[self.pos..]
    }

    fn range(start: usize, end: usize) -> TextRange {
        TextRange::new(start as u32, end as u32)
    }

    /// A token of `len` bytes at the current position, after the gap that
    /// began at `gap`.
    fn tok(&mut self, kind: K, gap: usize, len: usize) -> Token {
        let start = self.pos;
        self.pos += len;
        Token::new(kind, Self::range(gap, start), Self::range(start, self.pos))
    }

    fn flagged(&mut self, kind: K, gap: usize, len: usize, flags: TokenFlags) -> Token {
        let mut t = self.tok(kind, gap, len);
        t.flags = flags;
        t
    }

    fn erroneous(&mut self, kind: K, gap: usize, len: usize, message: &str) -> Token {
        let mut t = self.tok(kind, gap, len);
        t.errors.push(LexError {
            code: codes::SRC0002,
            range: t.range,
            message: message.into(),
        });
        t
    }

    /// Skips spaces, tabs, line terminators and, when `comments`, `//`
    /// comments.
    fn skip_trivia(&mut self, comments: bool) {
        let b = self.text.as_bytes();
        while self.pos < b.len() {
            match b[self.pos] {
                b' ' | b'\t' | b'\n' => self.pos += 1,
                b'\r' if b.get(self.pos + 1) == Some(&b'\n') => self.pos += 2,
                b'/' if comments && b.get(self.pos + 1) == Some(&b'/') => {
                    while self.pos < b.len() && b[self.pos] != b'\n' && b[self.pos] != b'\r' {
                        self.pos += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn code(&mut self, ctx: LexContext) -> Token {
        let gap = self.pos;
        self.skip_trivia(true);
        let rest = self.rest().to_owned();
        let b = rest.as_bytes();
        let Some(&c) = b.first() else {
            return self.tok(K::EOF, gap, 0);
        };
        match c {
            b'"' => return self.string(ctx, gap, 0, K::STRING, K::STRING_START),
            b'\'' => return self.raw_string(gap),
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let n = b
                    .iter()
                    .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
                    .count();
                let word = &rest[..n];
                if b.get(n) == Some(&b'"') {
                    match word {
                        "sql" => return self.string(ctx, gap, 3, K::SQL, K::SQL_START),
                        "sh" => return self.string(ctx, gap, 2, K::SH, K::SH_START),
                        "re" => return self.raw_tagged(gap, 2, K::REGEX, true),
                        "cron" => return self.raw_tagged(gap, 4, K::CRON, false),
                        _ => {}
                    }
                }
                let kind = if word == "_" {
                    K::UNDERSCORE
                } else if c.is_ascii_uppercase() {
                    K::UPPER
                } else {
                    K::reserved_word(word).unwrap_or(K::LOWER)
                };
                return self.tok(kind, gap, n);
            }
            c if c.is_ascii_digit() => return self.number(gap, &rest),
            b'<' if ctx == LexContext::Operand && b.get(1).is_some_and(u8::is_ascii_alphabetic) => {
                self.modes.push(Mode::Tag {
                    end: false,
                    name: None,
                });
                return self.tok(K::TAG_START, gap, 1);
            }
            b'<' if ctx == LexContext::Operand && b.get(1) == Some(&b'>') => {
                self.modes.push(Mode::Text);
                return self.tok(K::FRAGMENT_START, gap, 2);
            }
            b'{' => {
                if let Some(Mode::Hole { braces }) = self.modes.last_mut() {
                    *braces += 1;
                }
                return self.tok(K::L_BRACE, gap, 1);
            }
            b'}' => {
                match self.modes.last_mut() {
                    Some(Mode::Hole { braces: 0 }) => {
                        self.modes.pop();
                    }
                    Some(Mode::Hole { braces }) => *braces -= 1,
                    _ => {}
                }
                return self.tok(K::R_BRACE, gap, 1);
            }
            _ => {}
        }
        for op in OPERATORS {
            if !rest.starts_with(op) {
                continue;
            }
            // §2.8(1): where a type is read, `>` is a token by itself. It
            // names no exception for `?`, so `?.` and `??` stay joined.
            let joined_where_a_type_ends = op == ">=";
            if ctx == LexContext::Type && joined_where_a_type_ends {
                continue;
            }
            return self.tok(punct(op), gap, op.len());
        }
        let n = rest.chars().next().map_or(1, char::len_utf8);
        self.erroneous(K::ERROR_TOKEN, gap, n, "no token begins here")
    }

    fn number(&mut self, gap: usize, rest: &str) -> Token {
        let b = rest.as_bytes();
        let digits = |from: usize| {
            b[from..]
                .iter()
                .take_while(|c| c.is_ascii_digit() || **c == b'_')
                .count()
        };
        let mut n = digits(0);
        let mut decimal = false;
        if b.get(n) == Some(&b'.') && b.get(n + 1).is_some_and(u8::is_ascii_digit) {
            n += 1 + digits(n + 1);
            decimal = true;
        }
        let suffix = b[n..]
            .iter()
            .take_while(|c| c.is_ascii_alphabetic())
            .count();
        let kind = match &rest[n..n + suffix] {
            "" if decimal => K::DECIMAL,
            "" => K::INT,
            "f" => K::FLOAT,
            "ms" | "s" | "m" | "h" | "d" => K::DURATION,
            "kb" | "mb" | "gb" => K::SIZE,
            _ => return self.erroneous(K::INT, gap, n + suffix, "unknown suffix"),
        };
        self.tok(kind, gap, n + suffix)
    }

    /// A double-quoted literal after a tag of `prefix` bytes: the whole
    /// literal when it has no hole, else its opening token, entering string
    /// mode. In the path context the string is a `PATH` (§2.7: the string
    /// after a verb or `group` is one), up to its closing quote or the end
    /// of the line, with an error when it breaks the form of a path.
    fn string(&mut self, ctx: LexContext, gap: usize, prefix: usize, whole: K, start: K) -> Token {
        let rest = self.rest().to_owned();
        let b = rest.as_bytes();
        if ctx == LexContext::Path && prefix == 0 {
            let line = rest[1..].find(['\n', '\r']).map_or(rest.len(), |e| e + 1);
            return match rest[1..line].find('"') {
                Some(end) if is_path(&rest[1..end + 1]) => self.tok(K::PATH, gap, end + 2),
                Some(end) => self.erroneous(K::PATH, gap, end + 2, "not a path"),
                None => self.erroneous(K::PATH, gap, line, "unterminated path"),
            };
        }
        let mut i = prefix + 1;
        loop {
            match b.get(i) {
                None => return self.erroneous(whole, gap, b.len(), "unterminated string"),
                Some(b'\\') => i += 2,
                Some(b'"') => return self.tok(whole, gap, i + 1),
                Some(b'{') => {
                    let t = self.tok(start, gap, prefix + 1);
                    self.modes.push(Mode::Str);
                    return t;
                }
                Some(_) => i += 1,
            }
        }
    }

    fn raw_string(&mut self, gap: usize) -> Token {
        match self.rest()[1..].find('\'') {
            Some(i) => self.tok(K::RAW_STRING, gap, i + 2),
            None => {
                let n = self.rest().len();
                self.erroneous(K::RAW_STRING, gap, n, "unterminated raw string")
            }
        }
    }

    fn raw_tagged(&mut self, gap: usize, prefix: usize, kind: K, escaped_quote: bool) -> Token {
        let rest = self.rest().to_owned();
        let b = rest.as_bytes();
        let mut i = prefix + 1;
        loop {
            match b.get(i) {
                None => return self.erroneous(kind, gap, b.len(), "unterminated literal"),
                Some(b'\\') if escaped_quote && b.get(i + 1) == Some(&b'"') => i += 2,
                Some(b'"') => return self.tok(kind, gap, i + 1),
                Some(_) => i += 1,
            }
        }
    }

    fn in_string(&mut self) -> Token {
        let gap = self.pos;
        let b = self.rest().as_bytes().to_vec();
        match b.first() {
            None => self.tok(K::EOF, gap, 0),
            Some(b'"') => {
                self.modes.pop();
                self.tok(K::STRING_END, gap, 1)
            }
            Some(b'{') => {
                self.modes.push(Mode::Hole { braces: 0 });
                self.flagged(K::L_BRACE, gap, 1, TokenFlags::OPENS_HOLE)
            }
            Some(_) => {
                let mut i = 0;
                while i < b.len() && b[i] != b'"' && b[i] != b'{' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                self.tok(K::STRING_PART, gap, i.min(b.len()))
            }
        }
    }

    fn in_tag(&mut self, end: bool, name: Option<String>) -> Token {
        let gap = self.pos;
        self.skip_trivia(false);
        let rest = self.rest().to_owned();
        let b = rest.as_bytes();
        let Some(&c) = b.first() else {
            return self.tok(K::EOF, gap, 0);
        };
        let Some(name) = name else {
            if c == b'.' {
                return self.tok(K::DOT, gap, 1);
            }
            let n = b
                .iter()
                .take_while(|c| c.is_ascii_alphanumeric() || **c == b'-' || **c == b'_')
                .count();
            if n == 0 {
                return self.erroneous(K::ERROR_TOKEN, gap, 1, "no tag name");
            }
            if b.get(n) == Some(&b'.') {
                return self.tok(K::LOWER, gap, n);
            }
            let kind = if c.is_ascii_uppercase() {
                K::UPPER
            } else {
                K::HTML_NAME
            };
            if let Some(Mode::Tag { name, .. }) = self.modes.last_mut() {
                *name = Some(rest[..n].to_owned());
            }
            return self.tok(kind, gap, n);
        };
        if rest.starts_with("/>") {
            self.modes.pop();
            return self.tok(K::TAG_SELF_CLOSE, gap, 2);
        }
        match c {
            b'>' => {
                self.modes.pop();
                let mut flags = TokenFlags::NONE;
                let lower = name.to_ascii_lowercase();
                let void = VOID.contains(&lower.as_str());
                if end && void {
                    // It closed nothing: the text around it goes on.
                    self.modes.push(Mode::Text);
                    flags = TokenFlags::OPENS_CONTENT;
                } else if !end {
                    if void {
                    } else if lower == "script" || lower == "style" {
                        self.modes.push(Mode::Raw { name: lower });
                        flags = TokenFlags::OPENS_CONTENT;
                    } else {
                        self.modes.push(Mode::Text);
                        flags = TokenFlags::OPENS_CONTENT;
                    }
                }
                self.flagged(K::TAG_END, gap, 1, flags)
            }
            b'=' => self.tok(K::EQ, gap, 1),
            b'"' => self.string(LexContext::Code, gap, 0, K::STRING, K::STRING_START),
            b'\'' => self.raw_string(gap),
            b'{' => {
                self.modes.push(Mode::Hole { braces: 0 });
                self.flagged(K::L_BRACE, gap, 1, TokenFlags::OPENS_HOLE)
            }
            _ => {
                let n = b
                    .iter()
                    .take_while(|c| c.is_ascii_alphanumeric() || b"_:@.-".contains(c))
                    .count();
                if n == 0 {
                    let n = rest.chars().next().map_or(1, char::len_utf8);
                    return self.erroneous(K::ERROR_TOKEN, gap, n, "not an attribute");
                }
                self.tok(K::ATTR_NAME, gap, n)
            }
        }
    }

    fn in_text(&mut self) -> Token {
        let gap = self.pos;
        let rest = self.rest().to_owned();
        let b = rest.as_bytes();
        if b.is_empty() {
            return self.tok(K::EOF, gap, 0);
        }
        if rest.starts_with("</>") {
            self.modes.pop();
            return self.tok(K::FRAGMENT_END, gap, 3);
        }
        if rest.starts_with("</") {
            self.modes.pop();
            self.modes.push(Mode::Tag {
                end: true,
                name: None,
            });
            return self.tok(K::END_TAG_START, gap, 2);
        }
        if rest.starts_with("<>") {
            self.modes.push(Mode::Text);
            return self.tok(K::FRAGMENT_START, gap, 2);
        }
        if rest.starts_with("<!--") {
            let n = rest.find("-->").map_or(b.len(), |i| i + 3);
            return self.tok(K::COMMENT, gap, n);
        }
        if b[0] == b'<' && b.get(1).is_some_and(u8::is_ascii_alphabetic) {
            self.modes.push(Mode::Tag {
                end: false,
                name: None,
            });
            return self.tok(K::TAG_START, gap, 1);
        }
        if b[0] == b'{' {
            self.modes.push(Mode::Hole { braces: 0 });
            return self.flagged(K::L_BRACE, gap, 1, TokenFlags::OPENS_HOLE);
        }
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'<' | b'{' => break,
                b'\\' if matches!(b.get(i + 1), Some(b'{' | b'}')) => i += 2,
                _ => i += 1,
            }
        }
        if i == 0 {
            return self.erroneous(K::ERROR_TOKEN, gap, 1, "a `<` that begins nothing");
        }
        self.tok(K::TEXT, gap, i)
    }

    fn in_raw(&mut self, name: &str) -> Token {
        let gap = self.pos;
        let lower = self.rest().to_ascii_lowercase();
        match lower.find(&format!("</{name}")) {
            Some(0) => {
                self.modes.pop();
                self.modes.push(Mode::Tag {
                    end: true,
                    name: None,
                });
                self.tok(K::END_TAG_START, gap, 2)
            }
            Some(i) => self.tok(K::RAW_TEXT, gap, i),
            None if lower.is_empty() => self.tok(K::EOF, gap, 0),
            None => self.tok(K::RAW_TEXT, gap, lower.len()),
        }
    }
}

impl TokenSource for ModalLexer {
    type Checkpoint = (usize, Vec<Mode>);

    fn text(&self) -> &str {
        &self.text
    }

    fn next_token(&mut self, ctx: LexContext) -> Token {
        match self.modes.last().cloned() {
            None | Some(Mode::Hole { .. }) => self.code(ctx),
            Some(Mode::Str) => self.in_string(),
            Some(Mode::Tag { end, name }) => self.in_tag(end, name),
            Some(Mode::Text) => self.in_text(),
            Some(Mode::Raw { name }) => self.in_raw(&name),
        }
    }

    fn checkpoint(&self) -> Self::Checkpoint {
        (self.pos, self.modes.clone())
    }

    fn rewind(&mut self, checkpoint: Self::Checkpoint) {
        (self.pos, self.modes) = checkpoint;
    }
}

// ── Driving the parser core ─────────────────────────────────────────────────

fn file() -> FileId {
    SourceDb::new().add("test.ryo", "").expect("a file")
}

/// The parser core over the test double, driven as a grammar would.
pub struct Drive {
    pub p: Parser<ModalLexer>,
    src: String,
}

impl Drive {
    pub fn new(src: &str) -> Drive {
        Drive {
            p: Parser::new(
                ModalLexer::new(src),
                file(),
                ParseConfig::new(codes::SRC0001),
            ),
            src: src.to_owned(),
        }
    }

    /// Reads the current token in `ctx`, checks its kind and text, consumes
    /// it and returns its flags.
    #[track_caller]
    pub fn tok(&mut self, ctx: LexContext, kind: K, text: &str) -> TokenFlags {
        self.p.set_context(ctx);
        let found = self.p.current();
        let found_text = self.p.current_text().to_owned();
        assert_eq!(
            (found, found_text.as_str()),
            (kind, text),
            "the token read in {ctx:?}"
        );
        let flags = self.p.current_flags();
        self.p.bump();
        flags
    }

    /// [`Drive::tok`] for each of `tokens`, which carry no flags.
    #[track_caller]
    pub fn seq(&mut self, tokens: &[(LexContext, K, &str)]) {
        for &(ctx, kind, text) in tokens {
            let flags = self.tok(ctx, kind, text);
            assert_eq!(flags, TokenFlags::NONE, "{kind:?} {text:?} has no flags");
        }
    }

    /// Opens a node of `kind` around what `f` reads.
    pub fn node(&mut self, kind: K, f: impl FnOnce(&mut Drive)) {
        let m = self.p.start();
        f(self);
        m.complete(&mut self.p, kind);
    }

    /// The innermost open bracket.
    pub fn bracket(&self) -> Option<Bracket> {
        self.p.innermost_bracket()
    }

    /// Finishes the parse and checks that the tree prints the source.
    #[track_caller]
    pub fn finish(self) -> Parse {
        let parse = self.p.finish();
        assert_eq!(
            parse.syntax().print(),
            self.src,
            "the tree prints the source"
        );
        assert_eq!(parse.syntax().kind(), K::PROGRAM, "one root");
        parse
    }
}

/// Runs `f` inside a `PROGRAM` node and consumes `EOF`.
/// Whether `content` (between the quotes) has the form of a `PATH` (§2.7):
/// `/`, then segments separated by `/`, each literal characters or one
/// parameter `{name}`, `{name.name}` or `{name...}`, with no `/` at the end
/// unless the path is `/` alone.
fn is_path(content: &str) -> bool {
    let Some(body) = content.strip_prefix('/') else {
        return false;
    };
    if body.is_empty() {
        return true;
    }
    let lower = |s: &str| {
        let mut c = s.chars();
        c.next().is_some_and(|f| f.is_ascii_lowercase())
            && c.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    body.split('/').all(|seg| {
        if let Some(param) = seg.strip_prefix('{').and_then(|p| p.strip_suffix('}')) {
            let name = param.strip_suffix("...").unwrap_or(param);
            match name.split_once('.') {
                Some((a, b)) => lower(a) && lower(b) && !param.ends_with("..."),
                None => lower(name),
            }
        } else {
            !seg.is_empty()
                && !seg.chars().any(|c| {
                    matches!(c, '{' | '}' | '?' | '#' | '"' | '\\')
                        || c.is_whitespace()
                        || c.is_control()
                })
        }
    })
}

fn program(src: &str, f: impl FnOnce(&mut Drive)) -> Parse {
    let mut d = Drive::new(src);
    d.node(K::PROGRAM, |d| {
        f(d);
        d.tok(C, K::EOF, "");
    });
    d.finish()
}

#[track_caller]
fn hole(flags: TokenFlags) {
    assert!(
        flags.contains(TokenFlags::OPENS_HOLE),
        "a hole's brace: {flags:?}"
    );
    assert!(!flags.contains(TokenFlags::OPENS_CONTENT));
}

#[track_caller]
fn content(flags: TokenFlags) {
    assert!(
        flags.contains(TokenFlags::OPENS_CONTENT),
        "this `>` opens content: {flags:?}"
    );
}

// ── The mode switches ───────────────────────────────────────────────────────

#[test]
fn the_context_decides_between_markup_and_comparison() {
    let src = "x = a <b\nz = a <\n  b\nlet y = <b>hi</b>\n";
    let parse = program(src, |d| {
        d.seq(&[(C, K::LOWER, "x"), (C, K::EQ, "="), (O, K::LOWER, "a")]);
        // The same `<` read in two contexts (§2.8(1), §2.10, §3.9 rule 6).
        assert_eq!(
            d.p.current_in(O),
            K::TAG_START,
            "`<b` in operand position begins an element"
        );
        assert_eq!(d.p.current_in(C), K::LT, "elsewhere it is a comparison");
        assert_eq!(d.p.current_in(O), K::TAG_START);
        d.tok(C, K::LT, "<");
        // Reading it as a tag and then again as `<` left no tag mode behind:
        // `b` is a name, not a tag name.
        d.seq(&[(O, K::LOWER, "b"), (C, K::NEWLINE, "\n")]);
        // A `<` comparison that ends a line leaves it unfinished.
        d.seq(&[
            (C, K::LOWER, "z"),
            (C, K::EQ, "="),
            (O, K::LOWER, "a"),
            (C, K::LT, "<"),
        ]);
        d.seq(&[(O, K::LOWER, "b"), (C, K::NEWLINE, "\n")]);
        d.seq(&[(C, K::LET_KW, "let"), (C, K::LOWER, "y"), (C, K::EQ, "=")]);
        d.node(K::ELEMENT, |d| {
            d.tok(O, K::TAG_START, "<");
            assert_eq!(d.bracket(), Some(Bracket::Tag));
            d.tok(C, K::HTML_NAME, "b");
            content(d.tok(C, K::TAG_END, ">"));
            assert_eq!(d.bracket(), Some(Bracket::Content));
            d.tok(C, K::TEXT, "hi");
            d.tok(C, K::END_TAG_START, "</");
            assert_eq!(d.bracket(), Some(Bracket::Tag));
            d.tok(C, K::HTML_NAME, "b");
            assert_eq!(
                d.tok(C, K::TAG_END, ">"),
                TokenFlags::NONE,
                "an end tag's `>` opens nothing"
            );
        });
        assert_eq!(d.bracket(), None);
        d.tok(C, K::NEWLINE, "\n");
    });
    assert!(parse.diagnostics.is_empty());
}

#[test]
fn strings_switch_to_code_in_holes_and_back() {
    let src = "let s = \"a {f(\"x {y}\")} b\n{z}\"\nt = \"{a\n}\" + {b\n}\n";
    let parse = program(src, |d| {
        d.seq(&[(C, K::LET_KW, "let"), (C, K::LOWER, "s"), (C, K::EQ, "=")]);
        d.node(K::TEMPLATE, |d| {
            d.tok(O, K::STRING_START, "\"");
            assert_eq!(d.bracket(), Some(Bracket::Template));
            d.tok(C, K::STRING_PART, "a ");
            d.node(K::TEMPLATE_HOLE, |d| {
                hole(d.tok(C, K::L_BRACE, "{"));
                assert_eq!(d.bracket(), Some(Bracket::Hole));
                d.seq(&[(O, K::LOWER, "f"), (C, K::L_PAREN, "(")]);
                // A string nested in a hole (§2.7(2)).
                d.tok(O, K::STRING_START, "\"");
                d.tok(C, K::STRING_PART, "x ");
                hole(d.tok(C, K::L_BRACE, "{"));
                d.seq(&[
                    (O, K::LOWER, "y"),
                    (C, K::R_BRACE, "}"),
                    (C, K::STRING_END, "\""),
                ]);
                d.seq(&[(C, K::R_PAREN, ")")]);
                assert_eq!(d.bracket(), Some(Bracket::Hole));
                d.tok(C, K::R_BRACE, "}");
            });
            assert_eq!(d.bracket(), Some(Bracket::Template));
            // A line terminator in a string is part of its text.
            d.tok(C, K::STRING_PART, " b\n");
            d.node(K::TEMPLATE_HOLE, |d| {
                hole(d.tok(C, K::L_BRACE, "{"));
                d.seq(&[(O, K::LOWER, "z"), (C, K::R_BRACE, "}")]);
            });
            d.tok(C, K::STRING_END, "\"");
        });
        assert_eq!(d.bracket(), None);
        d.tok(C, K::NEWLINE, "\n");
        d.seq(&[(C, K::LOWER, "t"), (C, K::EQ, "=")]);
        d.tok(O, K::STRING_START, "\"");
        hole(d.tok(C, K::L_BRACE, "{"));
        d.tok(O, K::LOWER, "a");
        // Inside a hole, line ends are only gaps (§2.7(2), §2.9
        // clause 1) ...
        d.seq(&[
            (C, K::R_BRACE, "}"),
            (C, K::STRING_END, "\""),
            (C, K::PLUS, "+"),
        ]);
        d.tok(O, K::L_BRACE, "{");
        assert_eq!(d.bracket(), Some(Bracket::Brace));
        d.tok(O, K::LOWER, "b");
        // ... inside any other `{` it ends the statement.
        d.seq(&[
            (C, K::NEWLINE, "\n"),
            (C, K::R_BRACE, "}"),
            (C, K::NEWLINE, "\n"),
        ]);
    });
    assert!(parse.diagnostics.is_empty());
    let root = parse.syntax();
    let template = root
        .descendants()
        .find_map(ast::Template::cast)
        .expect("a template");
    let parts: Vec<String> = template
        .parts()
        .map(|p| match p {
            TemplatePart::Text(t) => format!("text {:?}", t.text()),
            TemplatePart::Hole(h) => format!("hole {:?}", h.syntax().text()),
        })
        .collect();
    assert_eq!(
        parts,
        [
            "text \"a \"",
            "hole \"{f(\\\"x {y}\\\")}\"",
            "text \" b\\n\"",
            "hole \"{z}\""
        ]
    );
    assert_eq!(template.start().map(|t| t.kind()), Some(K::STRING_START));
    assert_eq!(template.end().map(|t| t.kind()), Some(K::STRING_END));
}

#[test]
fn tagged_and_raw_literals() {
    let src = concat!(
        "q = sql\"select * from t where id = {id}\" + sh\"ls {dir}\" + sql\"select 1\"",
        " + re\"^\\\"[a-z]{2}\\\"$\" + cron\"0 * * * *\" + 'raw {not a hole} \\n'\n"
    );
    let parse = program(src, |d| {
        d.seq(&[(C, K::LOWER, "q"), (C, K::EQ, "=")]);
        d.tok(O, K::SQL_START, "sql\"");
        assert_eq!(d.bracket(), Some(Bracket::Template));
        d.tok(C, K::STRING_PART, "select * from t where id = ");
        hole(d.tok(C, K::L_BRACE, "{"));
        d.seq(&[
            (O, K::LOWER, "id"),
            (C, K::R_BRACE, "}"),
            (C, K::STRING_END, "\""),
            (C, K::PLUS, "+"),
        ]);
        d.tok(O, K::SH_START, "sh\"");
        d.tok(C, K::STRING_PART, "ls ");
        hole(d.tok(C, K::L_BRACE, "{"));
        d.seq(&[
            (O, K::LOWER, "dir"),
            (C, K::R_BRACE, "}"),
            (C, K::STRING_END, "\""),
            (C, K::PLUS, "+"),
        ]);
        d.seq(&[(O, K::SQL, "sql\"select 1\""), (C, K::PLUS, "+")]);
        // Raw-text literals are one token each: no holes (§2.2, §2.7).
        d.seq(&[(O, K::REGEX, "re\"^\\\"[a-z]{2}\\\"$\""), (C, K::PLUS, "+")]);
        d.seq(&[(O, K::CRON, "cron\"0 * * * *\""), (C, K::PLUS, "+")]);
        d.seq(&[
            (O, K::RAW_STRING, "'raw {not a hole} \\n'"),
            (C, K::NEWLINE, "\n"),
        ]);
    });
    assert!(parse.diagnostics.is_empty());
}

/// The source of [`markup_text_holes_and_nested_elements`]; also parsed
/// twice by the identity cases.
pub const MIXED_SRC: &str = "v = <ul class=\"list {kind}\"\n    id='main' data-n={n}>\n  {for x in xs { <li>{x}</li> }}\n  a \\{ b \\} c } d\n</ul>\n";

#[test]
fn markup_text_holes_and_nested_elements() {
    let parse = program(MIXED_SRC, |d| {
        d.seq(&[(C, K::LOWER, "v"), (C, K::EQ, "=")]);
        d.node(K::ELEMENT, |d| {
            d.tok(O, K::TAG_START, "<");
            d.tok(C, K::HTML_NAME, "ul");
            d.node(K::ATTRIBUTE, |d| {
                d.seq(&[(C, K::ATTR_NAME, "class"), (C, K::EQ, "=")]);
                // Tag → string → code → string → tag.
                d.tok(C, K::STRING_START, "\"");
                d.tok(C, K::STRING_PART, "list ");
                hole(d.tok(C, K::L_BRACE, "{"));
                d.seq(&[
                    (O, K::LOWER, "kind"),
                    (C, K::R_BRACE, "}"),
                    (C, K::STRING_END, "\""),
                ]);
            });
            assert_eq!(d.bracket(), Some(Bracket::Tag));
            // A line terminator inside a tag separates attributes (§2.10
            // Tags 2): no NEWLINE.
            d.node(K::ATTRIBUTE, |d| {
                d.seq(&[
                    (C, K::ATTR_NAME, "id"),
                    (C, K::EQ, "="),
                    (C, K::RAW_STRING, "'main'"),
                ])
            });
            d.node(K::ATTRIBUTE, |d| {
                d.seq(&[(C, K::ATTR_NAME, "data-n"), (C, K::EQ, "=")]);
                d.node(K::HOLE, |d| {
                    hole(d.tok(C, K::L_BRACE, "{"));
                    d.seq(&[(O, K::LOWER, "n"), (C, K::R_BRACE, "}")]);
                });
            });
            assert_eq!(d.bracket(), Some(Bracket::Tag));
            content(d.tok(C, K::TAG_END, ">"));
            d.tok(C, K::TEXT, "\n  ");
            d.node(K::HOLE, |d| {
                hole(d.tok(C, K::L_BRACE, "{"));
                d.seq(&[
                    (O, K::FOR_KW, "for"),
                    (C, K::LOWER, "x"),
                    (C, K::IN_KW, "in"),
                    (O, K::LOWER, "xs"),
                ]);
                d.tok(C, K::L_BRACE, "{");
                assert_eq!(d.bracket(), Some(Bracket::Brace));
                // Markup inside a hole inside markup.
                d.node(K::ELEMENT, |d| {
                    d.tok(O, K::TAG_START, "<");
                    d.tok(C, K::HTML_NAME, "li");
                    content(d.tok(C, K::TAG_END, ">"));
                    d.node(K::HOLE, |d| {
                        hole(d.tok(C, K::L_BRACE, "{"));
                        d.seq(&[(O, K::LOWER, "x"), (C, K::R_BRACE, "}")]);
                    });
                    d.seq(&[
                        (C, K::END_TAG_START, "</"),
                        (C, K::HTML_NAME, "li"),
                        (C, K::TAG_END, ">"),
                    ]);
                });
                d.tok(C, K::R_BRACE, "}");
                assert_eq!(d.bracket(), Some(Bracket::Hole));
                d.tok(C, K::R_BRACE, "}");
            });
            assert_eq!(d.bracket(), Some(Bracket::Content));
            // Escaped braces and a lone `}` are text; a line terminator in
            // text is part of it.
            d.tok(C, K::TEXT, "\n  a \\{ b \\} c } d\n");
            d.seq(&[
                (C, K::END_TAG_START, "</"),
                (C, K::HTML_NAME, "ul"),
                (C, K::TAG_END, ">"),
            ]);
        });
        d.tok(C, K::NEWLINE, "\n");
    });
    assert!(parse.diagnostics.is_empty());
    let root = parse.syntax();
    let ul = root
        .descendants()
        .find_map(ast::Element::cast)
        .expect("an element");
    assert_eq!(ul.attributes().count(), 3);
    assert_eq!(ul.children().count(), 3, "text, hole, text");
}

#[test]
fn void_self_closing_fragment_and_comment() {
    let src = "w = <>\n<br><img src=\"a.png\" /><ui.Icon name='x'/><!-- c -->tail</>\n";
    let parse = program(src, |d| {
        d.seq(&[(C, K::LOWER, "w"), (C, K::EQ, "=")]);
        d.tok(O, K::FRAGMENT_START, "<>");
        assert_eq!(d.bracket(), Some(Bracket::Content));
        d.tok(C, K::TEXT, "\n");
        d.seq(&[(C, K::TAG_START, "<"), (C, K::HTML_NAME, "br")]);
        assert_eq!(
            d.tok(C, K::TAG_END, ">"),
            TokenFlags::NONE,
            "a void element has no content"
        );
        assert_eq!(d.bracket(), Some(Bracket::Content));
        d.seq(&[
            (C, K::TAG_START, "<"),
            (C, K::HTML_NAME, "img"),
            (C, K::ATTR_NAME, "src"),
            (C, K::EQ, "="),
            (C, K::STRING, "\"a.png\""),
            (C, K::TAG_SELF_CLOSE, "/>"),
        ]);
        assert_eq!(d.bracket(), Some(Bracket::Content));
        // A component's name: `LOWER "."` then `UPPER` (§3.7 tag_name).
        d.seq(&[
            (C, K::TAG_START, "<"),
            (C, K::LOWER, "ui"),
            (C, K::DOT, "."),
            (C, K::UPPER, "Icon"),
            (C, K::ATTR_NAME, "name"),
            (C, K::EQ, "="),
            (C, K::RAW_STRING, "'x'"),
            (C, K::TAG_SELF_CLOSE, "/>"),
            (C, K::COMMENT, "<!-- c -->"),
            (C, K::TEXT, "tail"),
            (C, K::FRAGMENT_END, "</>"),
        ]);
        assert_eq!(d.bracket(), None);
        d.tok(C, K::NEWLINE, "\n");
    });
    assert!(parse.diagnostics.is_empty());
}

/// The end tag of a void element closes nothing (§2.10, protocol item 7):
/// the element around it, and the text of it, go on.
#[test]
fn the_end_tag_of_a_void_element_leaves_the_text_open() {
    let src = "w = <p>a</br>it's</p>\n";
    let parse = program(src, |d| {
        d.seq(&[(C, K::LOWER, "w"), (C, K::EQ, "=")]);
        d.node(K::ELEMENT, |d| {
            d.seq(&[(O, K::TAG_START, "<"), (C, K::HTML_NAME, "p")]);
            content(d.tok(C, K::TAG_END, ">"));
            d.tok(C, K::TEXT, "a");
            d.node(K::ERROR, |d| {
                d.seq(&[(C, K::END_TAG_START, "</"), (C, K::HTML_NAME, "br")]);
                content(d.tok(C, K::TAG_END, ">"));
            });
            assert_eq!(d.bracket(), Some(Bracket::Content));
            d.seq(&[
                (C, K::TEXT, "it's"),
                (C, K::END_TAG_START, "</"),
                (C, K::HTML_NAME, "p"),
            ]);
            assert_eq!(d.tok(C, K::TAG_END, ">"), TokenFlags::NONE);
        });
        assert_eq!(d.bracket(), None);
        d.tok(C, K::NEWLINE, "\n");
    });
    assert!(parse.diagnostics.is_empty());
}

#[test]
fn raw_text_for_script_and_style() {
    let src =
        "s = <div><script>if (a < b) { x = \"</scr\" }</scRIPT><style>p { a: b }</style></div>\n";
    let parse = program(src, |d| {
        d.seq(&[
            (C, K::LOWER, "s"),
            (C, K::EQ, "="),
            (O, K::TAG_START, "<"),
            (C, K::HTML_NAME, "div"),
        ]);
        content(d.tok(C, K::TAG_END, ">"));
        d.seq(&[(C, K::TAG_START, "<"), (C, K::HTML_NAME, "script")]);
        content(d.tok(C, K::TAG_END, ">"));
        // Raw text up to the first `</script`, whatever its case (§2.10).
        d.tok(C, K::RAW_TEXT, "if (a < b) { x = \"</scr\" }");
        d.seq(&[
            (C, K::END_TAG_START, "</"),
            (C, K::HTML_NAME, "scRIPT"),
            (C, K::TAG_END, ">"),
        ]);
        assert_eq!(d.bracket(), Some(Bracket::Content));
        d.seq(&[(C, K::TAG_START, "<"), (C, K::HTML_NAME, "style")]);
        content(d.tok(C, K::TAG_END, ">"));
        d.tok(C, K::RAW_TEXT, "p { a: b }");
        d.seq(&[
            (C, K::END_TAG_START, "</"),
            (C, K::HTML_NAME, "style"),
            (C, K::TAG_END, ">"),
        ]);
        d.seq(&[
            (C, K::END_TAG_START, "</"),
            (C, K::HTML_NAME, "div"),
            (C, K::TAG_END, ">"),
        ]);
        assert_eq!(d.bracket(), None);
        d.tok(C, K::NEWLINE, "\n");
    });
    assert!(parse.diagnostics.is_empty());
}

#[test]
fn the_type_context_splits_operators_where_a_type_ends() {
    let src = "let m: map<str, int>= x\nlet n: int?.y\nlet o: int?? 0\nlet q: int?\nlet t: list<int>\nlet c = a >\n  b\n";
    let parse = program(src, |d| {
        d.seq(&[
            (C, K::LET_KW, "let"),
            (C, K::LOWER, "m"),
            (C, K::COLON, ":"),
        ]);
        d.seq(&[
            (T, K::LOWER, "map"),
            (T, K::LT, "<"),
            (T, K::LOWER, "str"),
            (T, K::COMMA, ","),
            (T, K::LOWER, "int"),
        ]);
        assert_eq!(d.p.current_in(C), K::GT_EQ, "longest match in code");
        assert_eq!(d.p.current_in(T), K::GT, "`>` alone where a type is read");
        d.seq(&[
            (T, K::GT, ">"),
            (C, K::EQ, "="),
            (O, K::LOWER, "x"),
            (C, K::NEWLINE, "\n"),
        ]);
        d.seq(&[
            (C, K::LET_KW, "let"),
            (C, K::LOWER, "n"),
            (C, K::COLON, ":"),
            (T, K::LOWER, "int"),
        ]);
        // §2.8(1) makes no exception for `?`: longest match joins `?.` and
        // `??` in a type as in code (the reading that accepts fewer
        // programs; whether `label?.{` should split is put to the
        // specification's issues).
        assert_eq!(d.p.current_in(C), K::QUESTION_DOT);
        assert_eq!(d.p.current_in(T), K::QUESTION_DOT, "`?.` stays one token");
        d.seq(&[
            (T, K::QUESTION_DOT, "?."),
            (C, K::LOWER, "y"),
            (C, K::NEWLINE, "\n"),
        ]);
        d.seq(&[
            (C, K::LET_KW, "let"),
            (C, K::LOWER, "o"),
            (C, K::COLON, ":"),
            (T, K::LOWER, "int"),
        ]);
        assert_eq!(d.p.current_in(C), K::QUESTION_QUESTION);
        assert_eq!(
            d.p.current_in(T),
            K::QUESTION_QUESTION,
            "`??` stays one token"
        );
        d.seq(&[
            (T, K::QUESTION_QUESTION, "??"),
            (C, K::INT, "0"),
            (C, K::NEWLINE, "\n"),
        ]);
        // A `?` that nothing joins is the nullable marker on its own.
        d.seq(&[
            (C, K::LET_KW, "let"),
            (C, K::LOWER, "q"),
            (C, K::COLON, ":"),
            (T, K::LOWER, "int"),
            (T, K::QUESTION, "?"),
            (C, K::NEWLINE, "\n"),
        ]);
        // A `>` that closes type arguments finishes the line (§2.9 clause 2) ...
        d.seq(&[
            (C, K::LET_KW, "let"),
            (C, K::LOWER, "t"),
            (C, K::COLON, ":"),
        ]);
        d.seq(&[
            (T, K::LOWER, "list"),
            (T, K::LT, "<"),
            (T, K::LOWER, "int"),
            (T, K::GT, ">"),
        ]);
        d.tok(C, K::NEWLINE, "\n");
        // ... a comparison `>` leaves it unfinished.
        d.seq(&[
            (C, K::LET_KW, "let"),
            (C, K::LOWER, "c"),
            (C, K::EQ, "="),
            (O, K::LOWER, "a"),
            (C, K::GT, ">"),
        ]);
        d.seq(&[(O, K::LOWER, "b"), (C, K::NEWLINE, "\n")]);
    });
    assert!(parse.diagnostics.is_empty());
}

#[test]
fn the_path_context_reads_a_path() {
    let src = "get \"/users/{id}\" => users.show\nlet p = \"/users/{id}\"\n";
    let parse = program(src, |d| {
        // A header word is read as `LOWER` and remapped by the parser.
        assert_eq!(d.p.current(), K::LOWER);
        assert!(d.p.at_word(K::GET_KW));
        assert!(!d.p.at_word(K::POST_KW));
        d.p.bump_remap(K::GET_KW);
        assert_eq!(
            d.p.current_in(C),
            K::STRING_START,
            "an ordinary string with a hole"
        );
        assert_eq!(
            d.p.current_in(P),
            K::PATH,
            "after a verb, a path whose braces are no holes"
        );
        d.seq(&[
            (P, K::PATH, "\"/users/{id}\""),
            (C, K::FAT_ARROW, "=>"),
            (C, K::LOWER, "users"),
            (C, K::DOT, "."),
            (C, K::LOWER, "show"),
            (C, K::NEWLINE, "\n"),
            (C, K::LET_KW, "let"),
            (C, K::LOWER, "p"),
            (C, K::EQ, "="),
            (O, K::STRING_START, "\""),
            (C, K::STRING_PART, "/users/"),
        ]);
        hole(d.tok(C, K::L_BRACE, "{"));
        d.seq(&[
            (O, K::LOWER, "id"),
            (C, K::R_BRACE, "}"),
            (C, K::STRING_END, "\""),
            (C, K::NEWLINE, "\n"),
        ]);
    });
    assert!(parse.diagnostics.is_empty());
    let kinds: Vec<K> = parse.syntax().tokens().map(|t| t.kind()).take(2).collect();
    assert_eq!(
        kinds,
        [K::GET_KW, K::PATH],
        "the remapped word is in the tree as its kind"
    );
}

/// §2.7: the string after a verb *is* a `PATH`, so a string there that
/// breaks the form of a path is still one `PATH` token, whose braces are no
/// holes, and the error is the lexer's, reported when it is consumed
/// (protocol item 5 of `ryo_syntax::token`).
#[test]
fn a_malformed_path_is_one_path_token_with_an_error() {
    let src = "get \"users/{id}\" => a\npost \"/a b/\" => b\n";
    let parse = program(src, |d| {
        d.p.bump_remap(K::GET_KW);
        assert_eq!(
            d.p.current_in(C),
            K::STRING_START,
            "in code, a string with a hole"
        );
        d.seq(&[
            (P, K::PATH, "\"users/{id}\""),
            (C, K::FAT_ARROW, "=>"),
            (O, K::LOWER, "a"),
            (C, K::NEWLINE, "\n"),
        ]);
        d.p.bump_remap(K::POST_KW);
        d.seq(&[
            (P, K::PATH, "\"/a b/\""),
            (C, K::FAT_ARROW, "=>"),
            (O, K::LOWER, "b"),
            (C, K::NEWLINE, "\n"),
        ]);
    });
    let at: Vec<TextRange> = parse.diagnostics.iter().map(|d| d.span().range).collect();
    assert_eq!(
        at,
        [TextRange::new(4, 16), TextRange::new(27, 34)],
        "one error per malformed path, at the path"
    );
    let kinds: Vec<K> = parse.syntax().tokens().map(|t| t.kind()).collect();
    assert!(!kinds.contains(&K::L_BRACE), "a path's braces are no holes");
}

#[test]
fn comments_exist_in_code_mode_only() {
    let src = "x = \"a // b\" + <p>c // d <!-- e --></p> // f\ny\n";
    let parse = program(src, |d| {
        d.seq(&[
            (C, K::LOWER, "x"),
            (C, K::EQ, "="),
            (O, K::STRING, "\"a // b\""),
            (C, K::PLUS, "+"),
            (O, K::TAG_START, "<"),
            (C, K::HTML_NAME, "p"),
        ]);
        content(d.tok(C, K::TAG_END, ">"));
        d.seq(&[
            (C, K::TEXT, "c // d "),
            (C, K::COMMENT, "<!-- e -->"),
            (C, K::END_TAG_START, "</"),
            (C, K::HTML_NAME, "p"),
            (C, K::TAG_END, ">"),
        ]);
        assert_eq!(d.p.current(), K::NEWLINE);
        assert_eq!(
            &d.src[d.p.current_gap().to_usize()],
            " // f",
            "in code mode `//` begins a comment"
        );
        d.seq(&[
            (C, K::NEWLINE, "\n"),
            (C, K::LOWER, "y"),
            (C, K::NEWLINE, "\n"),
        ]);
    });
    assert!(parse.diagnostics.is_empty());
}

#[test]
fn rewinding_restores_the_modes() {
    let src = "v = <p>a<b>c</b>{d}</p>\n";
    let parse = program(src, |d| {
        d.seq(&[
            (C, K::LOWER, "v"),
            (C, K::EQ, "="),
            (O, K::TAG_START, "<"),
            (C, K::HTML_NAME, "p"),
        ]);
        content(d.tok(C, K::TAG_END, ">"));
        d.tok(C, K::TEXT, "a");
        // Look ahead through a nested element and a hole, then come back.
        let seen = d.p.probe(|p| {
            let mut seen = Vec::new();
            while !matches!(p.current(), K::END_TAG_START if seen.len() > 6) && !p.at_eof() {
                seen.push(p.current());
                p.bump();
            }
            seen
        });
        assert_eq!(
            seen,
            [
                K::TAG_START,
                K::HTML_NAME,
                K::TAG_END,
                K::TEXT,
                K::END_TAG_START,
                K::HTML_NAME,
                K::TAG_END,
                K::L_BRACE,
                K::LOWER,
                K::R_BRACE
            ]
        );
        assert_eq!(
            d.bracket(),
            Some(Bracket::Content),
            "the brackets are restored"
        );
        // The lexer is back in text mode at `<b>`.
        d.seq(&[(C, K::TAG_START, "<"), (C, K::HTML_NAME, "b")]);
        let cp = d.p.checkpoint();
        content(d.tok(C, K::TAG_END, ">"));
        d.tok(C, K::TEXT, "c");
        d.p.rewind(cp);
        assert_eq!(d.bracket(), Some(Bracket::Tag));
        content(d.tok(C, K::TAG_END, ">"));
        d.seq(&[
            (C, K::TEXT, "c"),
            (C, K::END_TAG_START, "</"),
            (C, K::HTML_NAME, "b"),
            (C, K::TAG_END, ">"),
        ]);
        hole(d.tok(C, K::L_BRACE, "{"));
        d.seq(&[(O, K::LOWER, "d"), (C, K::R_BRACE, "}")]);
        d.seq(&[
            (C, K::END_TAG_START, "</"),
            (C, K::HTML_NAME, "p"),
            (C, K::TAG_END, ">"),
            (C, K::NEWLINE, "\n"),
        ]);
    });
    assert!(parse.diagnostics.is_empty());
}

#[test]
fn lexical_errors_are_reported_when_consumed() {
    let src = "a # b\nc \"open";
    let parse = program(src, |d| {
        d.tok(C, K::LOWER, "a");
        // The core consumes the error token itself (protocol item 8).
        d.seq(&[
            (C, K::LOWER, "b"),
            (C, K::NEWLINE, "\n"),
            (C, K::LOWER, "c"),
        ]);
        // A lookahead that reads the malformed string and is abandoned
        // reports nothing.
        d.p.probe(|p| p.bump());
        d.tok(C, K::STRING, "\"open");
    });
    let codes_found: Vec<_> = parse.diagnostics.iter().map(|d| d.code()).collect();
    assert_eq!(
        codes_found,
        [codes::SRC0002, codes::SRC0002],
        "one for `#`, one for the string"
    );
    let ranges: Vec<_> = parse.diagnostics.iter().map(|d| d.span().range).collect();
    assert_eq!(ranges, [TextRange::new(2, 3), TextRange::new(8, 13)]);
    let error = parse
        .syntax()
        .tokens()
        .find(|t| t.kind() == K::ERROR_TOKEN)
        .expect("the error token is in the tree");
    assert_eq!(error.text(), "#");
}

#[test]
fn the_test_double_keeps_the_protocol() {
    // Tiling, EOF repeated with the trailing trivia, and rewinding, checked
    // on the double itself so that the cases above rest on a valid source.
    let src = "a \"x{b}y\" // c\n";
    let mut lx = ModalLexer::new(src);
    let mut at = 0u32;
    let mut kinds = Vec::new();
    let mut cp = None;
    loop {
        if kinds.len() == 3 {
            cp = Some(lx.checkpoint());
        }
        let t = lx.next_token(C);
        assert_eq!(t.gap.start(), at, "tiling");
        assert_eq!(t.gap.end(), t.range.start());
        at = t.range.end();
        kinds.push(t.kind);
        if t.kind == K::EOF {
            assert_eq!(&src[t.gap.to_usize()], " // c\n");
            break;
        }
    }
    assert_eq!(
        kinds,
        [
            K::LOWER,
            K::STRING_START,
            K::STRING_PART,
            K::L_BRACE,
            K::LOWER,
            K::R_BRACE,
            K::STRING_PART,
            K::STRING_END,
            K::EOF
        ]
    );
    let again = lx.next_token(C);
    assert_eq!(
        (again.kind, again.gap, again.range),
        (K::EOF, TextRange::empty(at), TextRange::empty(at))
    );
    lx.rewind(cp.expect("a checkpoint"));
    let t = lx.next_token(O);
    assert_eq!(t.kind, K::L_BRACE);
    assert!(
        t.flags.contains(TokenFlags::OPENS_HOLE),
        "rewinding restored string mode"
    );
}

/// Drives the parser over `src` as a grammar would at the level of tokens,
/// grouping each line into a node: used to parse the same text twice.
pub fn parse_mixed(src: &str) -> Parse {
    let mut p = Parser::new(
        ModalLexer::new(src),
        file(),
        ParseConfig::new(codes::SRC0001),
    );
    let root = p.start();
    let mut prev = K::NEWLINE;
    let mut line: Option<Marker> = None;
    loop {
        let operand = matches!(
            prev,
            K::EQ | K::L_BRACE | K::FAT_ARROW | K::L_PAREN | K::COMMA | K::IN_KW
        );
        p.set_context(if operand { O } else { C });
        let k = p.current();
        if k == K::EOF {
            break;
        }
        if k == K::NEWLINE {
            if let Some(m) = line.take() {
                let _ = m.complete(&mut p, K::ERROR);
            }
        } else if line.is_none() {
            line = Some(p.start());
        }
        p.bump();
        prev = k;
    }
    if let Some(m) = line.take() {
        let _ = m.complete(&mut p, K::ERROR);
    }
    p.bump();
    let _ = root.complete(&mut p, K::PROGRAM);
    p.finish()
}

// ── §2.9, the core's decision ───────────────────────────────────────────────

fn before(kind: K) -> Before {
    Before { kind, context: C }
}

#[test]
fn the_four_clauses_of_section_2_9() {
    let any = K::LOWER;
    // Clause 1: inside `(`, `[`, a hole's `{` or a tag, white space.
    for b in [Bracket::Paren, Bracket::Square, Bracket::Hole, Bracket::Tag] {
        assert!(
            !ends_statement(Some(b), before(K::LOWER), any),
            "inside {b:?}"
        );
    }
    // Inside any other `{`, `.{` included, and at top level: on to clause 2.
    for b in [None, Some(Bracket::Brace), Some(Bracket::ArmsBrace)] {
        assert!(
            ends_statement(b, before(K::LOWER), any),
            "in {b:?}, after a name, before a name"
        );
    }
    // Clause 2: the line is unfinished after these.
    let unfinished = [
        "+", "-", "*", "/", "%", "==", "!=", "<", "<=", ">", ">=", "&&", "||", "??", "..", "..<",
        "=", "+=", "-=", "*=", "/=", "%=", "=>", "->", ":", ",", ".", "?.", "|", "(", "[", "{",
        ".{",
    ];
    for op in unfinished {
        assert!(
            !ends_statement(None, before(punct(op)), any),
            "after {op:?}"
        );
        assert!(
            !ends_statement(Some(Bracket::Brace), before(punct(op)), any),
            "after {op:?}"
        );
    }
    for w in [K::IN_KW, K::IS_KW, K::ELSE_KW, K::CATCH_KW, K::THROW_KW] {
        assert!(!ends_statement(None, before(w), any), "after {w:?}");
    }
    // `<` and `>` count only as comparisons.
    for k in [K::LT, K::GT] {
        assert!(
            !ends_statement(None, before(k), any),
            "after a comparison {k:?}"
        );
        assert!(
            ends_statement(
                None,
                Before {
                    kind: k,
                    context: T
                },
                any
            ),
            "after {k:?} in a type"
        );
    }
    assert!(
        ends_statement(None, before(K::TAG_END), any),
        "after the `>` of a tag"
    );
    // Clause 3: the next line continues.
    let continues = [
        K::DOT,
        K::QUESTION_DOT,
        K::DOT_L_BRACE,
        K::QUESTION_QUESTION,
        K::AMP_AMP,
        K::PIPE_PIPE,
        K::ELSE_KW,
        K::CATCH_KW,
    ];
    for b in continues {
        assert!(!ends_statement(None, before(K::R_PAREN), b), "before {b:?}");
        assert!(
            !ends_statement(Some(Bracket::Brace), before(K::R_PAREN), b),
            "before {b:?} in a block"
        );
    }
    // ... except that directly inside arms a line starting with `.` is an arm.
    assert!(ends_statement(
        Some(Bracket::ArmsBrace),
        before(K::R_PAREN),
        K::DOT
    ));
    assert!(!ends_statement(
        Some(Bracket::ArmsBrace),
        before(K::R_PAREN),
        K::QUESTION_DOT
    ));
    assert!(!ends_statement(
        Some(Bracket::ArmsBrace),
        before(K::R_PAREN),
        K::AMP_AMP
    ));
    // Clause 4: otherwise a NEWLINE, before any other token.
    for b in [
        K::L_PAREN,
        K::L_BRACK,
        K::MINUS,
        K::BANG,
        K::LT,
        K::R_BRACE,
        K::EOF,
        K::LET_KW,
        K::UPPER,
    ] {
        assert!(ends_statement(None, before(K::R_PAREN), b), "before {b:?}");
    }
    assert!(
        ends_statement(None, before(K::RETURN_KW), any),
        "a line ending in `return` is finished: the return has no value"
    );
    // Several terminators make one NEWLINE, and none follows a DOC.
    assert!(!ends_statement(None, before(K::NEWLINE), any));
    assert!(!ends_statement(None, before(K::DOC), any));
}
