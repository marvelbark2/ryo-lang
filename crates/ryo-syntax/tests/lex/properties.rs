//! The protocol of `ryo_syntax::token` over arbitrary text and over
//! generated programs, well formed and damaged, in every sequence of
//! contexts. Nothing is persisted on failure.

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use ryo_base::TextRange;
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::kinds::WordClass;
use ryo_syntax::lex::{
    Lexer, StringPiece, TextSpace, cron_value, raw_string_value, regex_value, string_value,
    template_value, text_value,
};
use ryo_syntax::parse::{ParseConfig, Parser};
use ryo_syntax::token::{LexContext, Token, TokenFlags, TokenSource};
use ryo_syntax::tree::is_trivia;

use crate::support::{CONTEXTS, show, tokens};

fn config() -> ProptestConfig {
    ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

// ── What every text must satisfy ────────────────────────────────────────────

/// Whether a token of `kind` is only read in string, text or raw-text mode,
/// where there are no gaps (protocol item 2).
fn has_no_gap(kind: K) -> bool {
    matches!(
        kind,
        K::STRING_PART
            | K::STRING_END
            | K::TEXT
            | K::RAW_TEXT
            | K::COMMENT
            | K::END_TAG_START
            | K::FRAGMENT_END
    )
}

/// The characters of `src` that are errors wherever they stand (§2.1(2) and
/// (3)), by offset.
fn bad_characters(src: &str) -> impl Iterator<Item = u32> + '_ {
    let b = src.as_bytes();
    (0..b.len())
        .filter(move |&i| match b[i] {
            b'\r' => b.get(i + 1) != Some(&b'\n'),
            b'\t' | b'\n' => false,
            c => c < 0x20 || c == 0x7f,
        })
        .map(|i| i as u32)
}

/// Checks one token by itself: protocol items 2, 4 and 8.
fn check_token(src: &str, t: &Token) -> Result<(), TestCaseError> {
    let gap = &src[t.gap.to_usize()];
    let text = &src[t.range.to_usize()];
    prop_assert!(is_trivia(gap), "a gap holds trivia only: {t:?}");
    prop_assert!(!has_no_gap(t.kind) || gap.is_empty(), "{t:?}");
    if matches!(
        t.kind,
        K::ATTR_NAME | K::HTML_NAME | K::TAG_END | K::TAG_SELF_CLOSE
    ) {
        prop_assert!(!gap.contains('/'), "no comment in a tag: {t:?}");
    }
    prop_assert!(!matches!(t.kind, K::NEWLINE | K::DOC));
    prop_assert!(!matches!(
        t.kind.word_class(),
        Some(WordClass::Header | WordClass::Body)
    ));
    if let Some(fixed) = t.kind.fixed_text() {
        prop_assert_eq!(text, fixed);
    }
    // Errors lie in the gap and the token, in text order, each with a
    // message and a code of the lexer's area.
    let whole = TextRange::new(t.gap.start(), t.range.end());
    for e in &t.errors {
        prop_assert!(
            whole.start() <= e.range.start() && e.range.end() <= whole.end(),
            "{t:?}"
        );
        prop_assert!(src.is_char_boundary(e.range.start() as usize), "{t:?}");
        prop_assert!(src.is_char_boundary(e.range.end() as usize), "{t:?}");
        prop_assert!(e.code.id().starts_with("LEX") && !e.message.is_empty());
    }
    prop_assert!(
        t.errors
            .windows(2)
            .all(|e| e[0].range.start() <= e[1].range.start()),
        "{t:?}"
    );
    if t.kind == K::ERROR_TOKEN {
        let own: Vec<_> = t
            .errors
            .iter()
            .filter(|e| e.range.start() >= t.range.start())
            .collect();
        prop_assert_eq!(own.len(), 1, "one diagnostic for an error token: {:?}", t);
        prop_assert_eq!(own[0].range, t.range);
    }
    for at in bad_characters(src).filter(|at| whole.start() <= *at && *at < whole.end()) {
        prop_assert!(
            t.errors
                .iter()
                .any(|e| e.range.start() <= at && at < e.range.end()),
            "no error covers offset {at}: {t:?}"
        );
    }
    Ok(())
}

/// Reads `src` with `contexts` in turn and checks every item of the
/// protocol, going back over each token in every context.
fn check_protocol(src: &str, contexts: &[LexContext]) -> Result<(), TestCaseError> {
    let mut lexer = Lexer::new(src);
    let mut at = 0;
    let mut read = Vec::new();
    let mut copy = String::new();
    loop {
        let ctx = contexts[read.len() % contexts.len()];
        let before = lexer.checkpoint();
        let token = lexer.next_token(ctx);
        prop_assert_eq!(token.gap.start(), at, "gaps begin where tokens end");
        prop_assert_eq!(token.gap.end(), token.range.start());
        prop_assert_eq!(token.kind == K::EOF, token.range.is_empty(), "{:?}", token);
        at = token.range.end();
        copy.push_str(&src[token.gap.to_usize()]);
        copy.push_str(&src[token.range.to_usize()]);
        check_token(src, &token)?;
        for other in CONTEXTS {
            lexer.rewind(before);
            let again = lexer.next_token(other);
            prop_assert_eq!(
                again.kind == K::ERROR_TOKEN,
                token.kind == K::ERROR_TOKEN,
                "{:?} in {:?} and {:?} in {:?}",
                token,
                ctx,
                again,
                other
            );
            if other == ctx || token.kind == K::ERROR_TOKEN {
                prop_assert_eq!(&again, &token);
            }
        }
        lexer.rewind(before);
        prop_assert_eq!(&lexer.next_token(ctx), &token);
        let end = token.kind == K::EOF;
        read.push((before, ctx, token));
        if end {
            break;
        }
        prop_assert!(read.len() <= src.len(), "every token but EOF takes bytes");
    }
    prop_assert_eq!(copy, src, "the tokens reproduce the text");
    // Once more from every place, last to first: the same, and no memory.
    let held = lexer.heap_bytes();
    for (before, ctx, token) in read.iter().rev() {
        lexer.rewind(*before);
        prop_assert_eq!(&lexer.next_token(*ctx), token);
    }
    prop_assert_eq!(lexer.heap_bytes(), held);
    Ok(())
}

/// Checks that no value function panics on any token of `src`, and what they
/// say of the tokens they are for.
fn check_values(src: &str) -> Result<(), TestCaseError> {
    let mut pieces = Vec::new();
    for t in tokens(src) {
        let text = &src[t.range.to_usize()];
        for value in [
            string_value(text),
            raw_string_value(text),
            regex_value(text),
            text_value(text, TextSpace::Collapsed),
            text_value(text, TextSpace::Kept),
        ] {
            prop_assert!(value.len() <= text.len(), "{text:?}");
        }
        prop_assert!(text.contains(cron_value(text)));
        // Neither function invents or keeps a line terminator it should not.
        if t.kind == K::TEXT {
            let value = text_value(text, TextSpace::Collapsed);
            prop_assert!(!value.contains('\n'), "{text:?}");
        }
        match t.kind {
            K::STRING_PART => pieces.push(StringPiece::Text(text)),
            K::L_BRACE => pieces.push(StringPiece::Hole),
            _ => {}
        }
    }
    // Pieces in an order no literal has, too.
    let values = template_value(&pieces);
    prop_assert_eq!(values.len(), pieces.len());
    for (value, piece) in values.iter().zip(&pieces) {
        prop_assert_eq!(
            matches!(value, StringPiece::Hole),
            matches!(piece, StringPiece::Hole)
        );
    }
    Ok(())
}

/// Drives the parser core over `src`; its tree must print the text.
fn check_parser(src: &str, contexts: &[LexContext]) -> Result<(), TestCaseError> {
    let mut db = ryo_base::SourceDb::new();
    // A file loses the byte order mark at its start.
    let file = db.add("a.ryo", src).expect("a file");
    let src = db.file(file).text();
    let config = ParseConfig::new(ryo_base::codes::SRC0002);
    let mut p = Parser::new(Lexer::new(src), file, config);
    let root = p.start();
    let mut i = 0;
    loop {
        p.set_context(contexts[i % contexts.len()]);
        if p.at_eof() {
            break;
        }
        // Look ahead in another context, and come back.
        if i.is_multiple_of(3) {
            p.probe(|p| {
                p.set_context(contexts[(i + 1) % contexts.len()]);
                p.bump();
                p.bump();
            });
        }
        p.bump();
        i += 1;
    }
    p.bump();
    root.complete(&mut p, K::PROGRAM);
    prop_assert_eq!(p.finish().syntax().print(), src);
    Ok(())
}

// ── Arbitrary text ──────────────────────────────────────────────────────────

/// Pieces of text that begin, end or break something.
const PIECES: &[&str] = &[
    "\"",
    "'",
    "{",
    "}",
    ".{",
    "\\",
    "\\{",
    "\\\"",
    "\\u{",
    "\\u{41}",
    "\\q",
    "sql\"",
    "sh\"",
    "re\"",
    "cron\"",
    "t\"",
    "x\"",
    "<",
    ">",
    "/>",
    "</",
    "<>",
    "</>",
    "<a",
    "<A.b",
    "</a>",
    "<br>",
    "<script>",
    "</script",
    "<style>",
    "</STYLE>",
    "<!--",
    "-->",
    "<!doctype",
    "=",
    " ",
    "  ",
    "\t",
    "\n",
    "\r\n",
    "\r",
    "\u{0}",
    "\u{7f}",
    "\u{feff}",
    "é",
    "—",
    "名",
    "e\u{301}",
    "😀",
    "//",
    "///",
    "/",
    "a",
    "B",
    "aB",
    "a_b",
    "_",
    "0",
    "1",
    "1.5",
    "1e+",
    "0x",
    "0b1",
    "5m",
    "2kb",
    "_1",
    ".",
    "..",
    "..<",
    "...",
    "?.",
    "??",
    "?",
    "&&",
    "&",
    "||",
    "|",
    "->",
    "=>",
    ">=",
    "<=",
    "(",
    ")",
    "[",
    "]",
    ",",
    ":",
    ";",
    "#",
    "@",
    "-",
    "+",
    "%",
    "!",
    "get",
    "let",
    "/{a}",
    "/b",
];

fn context() -> impl Strategy<Value = LexContext> {
    select(&CONTEXTS[..])
}

/// Text made of [`PIECES`], with characters of any kind between.
fn soup() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        12 => select(PIECES).prop_map(str::to_owned),
        1 => any::<char>().prop_map(String::from),
    ];
    vec(piece, 0..60).prop_map(|pieces| pieces.concat())
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn the_protocol_holds_for_arbitrary_characters(
        src in "\\PC{0,40}|[\\x00-\\x7f]{0,80}|.{0,40}",
        contexts in vec(context(), 1..8),
    ) {
        check_protocol(&src, &contexts)?;
        check_values(&src)?;
    }

    #[test]
    fn the_protocol_holds_for_pieces_of_programs(
        src in soup(),
        contexts in vec(context(), 1..8),
    ) {
        check_protocol(&src, &contexts)?;
        check_values(&src)?;
        check_parser(&src, &contexts)?;
    }
}

// ── Generated programs ──────────────────────────────────────────────────────

/// What may stand before a token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gap {
    /// Nothing: in strings and text, or where a space changes the meaning.
    None,
    /// White space: in a tag.
    Tag,
    /// White space and comments.
    Code,
}

/// A token a program is made of.
#[derive(Clone, Debug)]
struct Piece {
    gap: Gap,
    kind: K,
    text: &'static str,
}

type Pieces = Vec<Piece>;

fn code(kind: K, text: &'static str) -> Piece {
    let gap = Gap::Code;
    Piece { gap, kind, text }
}

fn in_tag(kind: K, text: &'static str) -> Piece {
    let gap = Gap::Tag;
    Piece { gap, kind, text }
}

fn glued(kind: K, text: &'static str) -> Piece {
    let gap = Gap::None;
    Piece { gap, kind, text }
}

/// `pieces` with `gap` before the first.
fn after(gap: Gap, mut pieces: Pieces) -> Pieces {
    if let Some(first) = pieces.first_mut() {
        first.gap = gap;
    }
    pieces
}

fn one_of(kind: K, texts: &'static [&'static str]) -> BoxedStrategy<Pieces> {
    select(texts)
        .prop_map(move |text| vec![code(kind, text)])
        .boxed()
}

/// An operand of one token.
fn atom() -> BoxedStrategy<Pieces> {
    prop_oneof![
        one_of(
            K::LOWER,
            &["a", "user_id", "x1", "_y", "sql", "state", "type"]
        ),
        one_of(K::UPPER, &["User", "A", "T1"]),
        one_of(K::INT, &["0", "1_000", "0xfF", "0b1_0"]),
        one_of(K::DECIMAL, &["1.50", "0.1"]),
        one_of(K::FLOAT, &["1f", "1.5e-3f", "2E+1_0f"]),
        one_of(K::DURATION, &["5m", "10ms", "1d"]),
        one_of(K::SIZE, &["1kb", "2_0mb"]),
        one_of(K::TRUE_KW, &["true"]),
        one_of(K::IT_KW, &["it"]),
        one_of(K::STRING, STRINGS),
        one_of(K::RAW_STRING, &["''", "'{\"\\'", "'a\n// b'"]),
        one_of(K::SQL, &["sql\"select 'a'\""]),
        one_of(K::SH, &["sh\"ls -l\""]),
        one_of(K::REGEX, &["re\"\\d{2}\\\"\"", "re\"\""]),
        one_of(K::CRON, &["cron\"0 3 * * *\""]),
    ]
    .boxed()
}

const STRINGS: &[&str] = &[
    "\"\"",
    "\"a // b\"",
    "\"\\{\\\"\\\\\"",
    "\"\n  a}\n\"",
    "\"<é>\"",
];

/// Parts of a string with holes, and runs of markup text; none is empty.
const PARTS: &[&str] = &[
    "a",
    " ",
    "\n  ",
    "<b> 'c'",
    "// d",
    "\\{e\\}",
    "f}",
    "\\n\\u{41} é",
];
const TEXTS: &[&str] = &[
    "a",
    " ",
    "\n  ",
    "&amp; \"b\" 'c'",
    "// d",
    "\\{e\\}",
    "f}",
    "\\n > é",
];

/// `parts` in one, without a text right after a text: the two would be one
/// token.
fn separate(parts: Vec<Pieces>) -> Pieces {
    let is_text = |p: Option<&Piece>| p.is_some_and(|p| matches!(p.kind, K::TEXT | K::STRING_PART));
    let mut out = Pieces::new();
    for part in parts {
        if !(is_text(out.last()) && is_text(part.first())) {
            out.extend(after(Gap::None, part));
        }
    }
    out
}

/// A hole that holds `inner`.
fn hole(inner: Pieces) -> Pieces {
    let mut out = vec![glued(K::L_BRACE, "{")];
    out.extend(inner);
    out.push(code(K::R_BRACE, "}"));
    out
}

/// The openings of the literals with holes, the untagged one first.
const OPENINGS: &[(K, &str)] = &[
    (K::STRING_START, "\""),
    (K::SQL_START, "sql\""),
    (K::SH_START, "sh\""),
];

/// A literal with at least one hole, opened by one of `openings`.
fn template(
    openings: &'static [(K, &'static str)],
    expr: BoxedStrategy<Pieces>,
) -> BoxedStrategy<Pieces> {
    let open = select(openings);
    let hole = expr.prop_map(hole).boxed();
    let part = prop_oneof![one_of(K::STRING_PART, PARTS), hole.clone()].boxed();
    (open, vec(part.clone(), 0..3), hole, vec(part, 0..3))
        .prop_map(|((kind, open), mut parts, hole, more)| {
            parts.push(hole);
            parts.extend(more);
            let mut out = vec![code(kind, open)];
            out.extend(separate(parts));
            out.push(glued(K::STRING_END, "\""));
            out
        })
        .boxed()
}

/// The parts of an element's name.
type Name = &'static [(K, &'static str)];

/// The names of elements; none for a fragment.
const NAMES: &[Name] = &[
    &[],
    &[(K::HTML_NAME, "p")],
    &[(K::HTML_NAME, "my-tag")],
    &[(K::HTML_NAME, "pre")],
    &[(K::HTML_NAME, "br")],
    &[(K::HTML_NAME, "img")],
    &[(K::HTML_NAME, "script")],
    &[(K::HTML_NAME, "style")],
    &[(K::UPPER, "Card")],
    &[(K::LOWER, "ui"), (K::DOT, "."), (K::UPPER, "Card")],
];

fn attribute(expr: BoxedStrategy<Pieces>) -> BoxedStrategy<Pieces> {
    let name = select(vec!["a", "@click.prevent", "data-id", "let", "x:y"]);
    let value = prop_oneof![
        Just(Pieces::new()),
        one_of(K::STRING, STRINGS),
        one_of(K::RAW_STRING, &["'{c}'"]),
        template(&OPENINGS[..1], expr.clone()),
        expr.prop_map(hole),
    ];
    (name, value)
        .prop_map(|(name, value)| {
            let mut out = vec![in_tag(K::ATTR_NAME, name)];
            if !value.is_empty() {
                out.push(in_tag(K::EQ, "="));
                out.extend(after(Gap::Tag, value));
            }
            out
        })
        .boxed()
}

/// An element or a fragment, with `markup` in its content.
fn element(expr: BoxedStrategy<Pieces>, markup: BoxedStrategy<Pieces>) -> BoxedStrategy<Pieces> {
    let child = prop_oneof![
        3 => one_of(K::TEXT, TEXTS),
        2 => expr.clone().prop_map(hole),
        2 => markup,
        1 => Just(vec![glued(K::COMMENT, "<!-- {a} <b> -->")]),
        // The end tag of a void element, which closes nothing.
        1 => Just(vec![
            glued(K::END_TAG_START, "</"),
            glued(K::HTML_NAME, "br"),
            in_tag(K::TAG_END, ">"),
        ]),
    ];
    let attributes = vec(attribute(expr), 0..3);
    (select(NAMES), attributes, vec(child, 0..4), any::<bool>())
        .prop_map(|(name, attributes, children, closed)| {
            if name.is_empty() {
                let mut out = vec![code(K::FRAGMENT_START, "<>")];
                out.extend(separate(children));
                out.push(glued(K::FRAGMENT_END, "</>"));
                return out;
            }
            let named = name.iter().map(|(kind, text)| glued(*kind, text));
            let mut out = vec![code(K::TAG_START, "<")];
            out.extend(named.clone());
            out.extend(attributes.concat());
            if closed {
                out.push(in_tag(K::TAG_SELF_CLOSE, "/>"));
                return out;
            }
            out.push(in_tag(K::TAG_END, ">"));
            match name[0].1 {
                "br" | "img" => return out,
                "script" | "style" if children.is_empty() => {}
                "script" | "style" => {
                    out.push(glued(K::RAW_TEXT, "if (a < b) { \"c\" } // </b>"));
                }
                _ => out.extend(separate(children)),
            }
            out.push(glued(K::END_TAG_START, "</"));
            out.extend(named);
            out.push(in_tag(K::TAG_END, ">"));
            out
        })
        .boxed()
}

/// An expression: complete operands, with the operators and brackets around
/// them.
fn expression() -> BoxedStrategy<Pieces> {
    /// `inner` between `before` and `after`.
    fn around(
        inner: BoxedStrategy<Pieces>,
        before: &'static [(K, &'static str)],
        end: (K, &'static str),
    ) -> BoxedStrategy<Pieces> {
        let map = move |inner: Pieces| {
            let mut out: Pieces = before.iter().map(|(k, text)| code(*k, text)).collect();
            out.extend(inner);
            out.push(code(end.0, end.1));
            out
        };
        inner.prop_map(map).boxed()
    }
    atom()
        .prop_recursive(6, 80, 6, |inner| {
            let inner = inner.boxed();
            let operator = prop_oneof![
                one_of(K::PLUS, &["+"]),
                one_of(K::LT, &["<"]),
                one_of(K::GT_EQ, &[">="]),
                one_of(K::QUESTION_QUESTION, &["??"]),
                one_of(K::DOT_DOT_LT, &["..<"]),
                one_of(K::AMP_AMP, &["&&"]),
                one_of(K::COMMA, &[","]),
            ];
            let two = (inner.clone(), operator, inner.clone())
                .prop_map(|(a, operator, b)| [a, operator, b].concat())
                .boxed();
            let leaf = Just(vec![
                code(K::TAG_START, "<"),
                glued(K::HTML_NAME, "i"),
                in_tag(K::TAG_SELF_CLOSE, "/>"),
            ]);
            let nested = element(inner.clone(), leaf.boxed());
            prop_oneof![
                2 => template(OPENINGS, inner.clone()),
                3 => element(inner.clone(), nested),
                1 => two.clone(),
                1 => around(two, &[(K::LOWER, "f"), (K::L_PAREN, "(")], (K::R_PAREN, ")")),
                1 => around(
                    inner.clone(),
                    &[(K::DOT_L_BRACE, ".{"), (K::LOWER, "c"), (K::COLON, ":")],
                    (K::R_BRACE, "}"),
                ),
                1 => around(
                    inner,
                    &[(K::IF_KW, "if"), (K::TRUE_KW, "true"), (K::L_BRACE, "{")],
                    (K::R_BRACE, "}"),
                ),
            ]
        })
        .boxed()
}

/// The trivia written before a token of code, and of a tag. None is empty,
/// so that no two tokens join.
const CODE_GAPS: [&str; 6] = [" ", "\n", "\r\n\t", "  ", " // c \" { <\n", "\n/// d\r\n  "];
const TAG_GAPS: [&str; 4] = [" ", "\n", "\r\n\t", "  "];

/// Statements, each an expression after `let x =`, so that every expression
/// begins where an operand is expected: the text, and its tokens as [`show`]
/// writes them.
fn program() -> impl Strategy<Value = (String, Vec<String>)> {
    (vec(expression(), 1..4), vec(0usize..24, 1..12)).prop_map(|(statements, gaps)| {
        let mut gaps = gaps.into_iter().cycle();
        let mut src = String::new();
        let mut expected = Vec::new();
        for statement in statements {
            let start = [
                code(K::LET_KW, "let"),
                code(K::LOWER, "x"),
                code(K::EQ, "="),
            ];
            for piece in start.iter().chain(&statement) {
                let n = gaps.next().unwrap_or(0);
                src.push_str(match piece.gap {
                    Gap::None => "",
                    Gap::Tag => TAG_GAPS[n % TAG_GAPS.len()],
                    Gap::Code => CODE_GAPS[n % CODE_GAPS.len()],
                });
                src.push_str(piece.text);
                let text = piece.text.replace('\n', "⏎");
                expected.push(format!("{} {text}", piece.kind.name()));
            }
        }
        (src, expected)
    })
}

/// `src` with some of its characters replaced: at each index, so many of
/// them by a piece.
fn damaged(mut src: String, damage: Vec<(Index, usize, &str)>) -> String {
    for (at, length, piece) in damage {
        let mut start = at.index(src.len() + 1);
        while !src.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = (start + length).min(src.len());
        while !src.is_char_boundary(end) {
            end += 1;
        }
        src.replace_range(start..end, piece);
    }
    src
}

proptest! {
    #![proptest_config(config())]

    /// A generated program is read as the tokens it was made of, with no
    /// error, in the contexts a grammar would choose.
    #[test]
    fn a_program_is_read_as_it_was_written((src, expected) in program()) {
        let mut found = tokens(&src);
        prop_assert_eq!(found.pop().map(|t| t.kind), Some(K::EOF));
        let found: Vec<String> = found
            .into_iter()
            .map(|t| show(&Token { flags: TokenFlags::NONE, ..t }, &src))
            .collect();
        prop_assert_eq!(found, expected, "in {}", src);
    }

    /// Damaged programs, in the contexts a grammar would choose and in any.
    #[test]
    fn the_protocol_holds_for_damaged_programs(
        (src, _) in program(),
        damage in vec((any::<Index>(), 0usize..4, select(PIECES)), 0..6),
        contexts in vec(context(), 1..8),
    ) {
        let src = damaged(src, damage);
        check_protocol(&src, &contexts)?;
        check_values(&src)?;
        check_parser(&src, &contexts)?;
        for t in tokens(&src) {
            check_token(&src, &t)?;
        }
    }
}
