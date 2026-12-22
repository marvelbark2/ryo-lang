//! What is asked of [`format`]: which files are refused, what stays of the
//! bytes that are not in the tree, and a tree that no parser made.

use ryo_base::{Diagnostic, FileId, SourceDb, Span, TextRange};
use ryo_syntax::fmt::{Refusal, format, format_root};
use ryo_syntax::parse::{Parse, decl};

use super::common;
use super::grammar;

/// A file with these bytes.
fn load(bytes: &[u8]) -> (SourceDb, FileId) {
    let mut db = SourceDb::new();
    let loaded = db.load("a.ryo", bytes.to_vec()).expect("a new name");
    (db, loaded.file)
}

/// The parse of a text that has no error.
fn parse(text: &str) -> Parse {
    Parse {
        tree: grammar::parse(text).tree().clone(),
        diagnostics: Vec::new(),
    }
}

#[track_caller]
fn formatted(bytes: &[u8]) -> String {
    let (db, file) = load(bytes);
    let file = db.file(file);
    format(file, &parse(file.text())).expect("a file without an error")
}

#[test]
fn a_file() {
    assert_eq!(formatted(b"let a=1"), "let a = 1\n");
    assert_eq!(formatted(b""), "");
    assert_eq!(formatted(b"\n\n"), "");
}

#[test]
fn a_byte_order_mark_stays() {
    assert_eq!(formatted(b"\xef\xbb\xbflet a=1"), "\u{feff}let a = 1\n");
    assert_eq!(formatted(b"\xef\xbb\xbf"), "\u{feff}");
    // Only the first is one: another would be in the text (§2.1).
    assert!(!formatted(b"let a = \"\xef\xbb\xbf\"").starts_with('\u{feff}'));
}

#[test]
fn line_ends_are_line_feeds() {
    assert_eq!(
        formatted(b"// a\r\nlet a = b {\r\n  c // d\r\n}\r\n"),
        "// a\nlet a = b {\n  c // d\n}\n"
    );
    // But those of a literal and of raw text are part of it.
    assert_eq!(formatted(b"let a = \"b\r\n\"\r\n"), "let a = \"b\r\n\"\n");
    assert_eq!(
        formatted(b"let a = <style>\r\n b\r\n</style>"),
        "let a = <style>\r\n b\r\n</style>\n"
    );
    assert_eq!(
        formatted(b"let a = <pre>\r\n b\r\n</pre>"),
        "let a = <pre>\r\n b\r\n</pre>\n"
    );
    assert_eq!(
        formatted(b"let a = <p>\r\n b\r\n</p>"),
        "let a = <p>\n  b\n</p>\n"
    );
}

#[test]
fn invalid_utf8_is_refused() {
    let (db, file) = load(b"// \xff\nlet a=1");
    let file = db.file(file);
    // The text can be parsed, but it is not what the file holds.
    let parse = parse(file.text());
    assert_eq!(format(file, &parse), Err(Refusal::InvalidUtf8));
    assert_eq!(
        Refusal::InvalidUtf8.to_string(),
        "the file is not valid UTF-8"
    );
}

#[test]
fn a_syntax_error_is_refused() {
    let (db, id) = load(b"let a=1 let b=2");
    let file = db.file(id);
    // The parser reports what is missing beside a tree that may have no sign
    // of it. The first in the text counts, not the first reported.
    let whole =
        "PROGRAM[ITEM[LET_DECL[LET_KW LOWER EQ INT]] ITEM[LET_DECL[LET_KW LOWER EQ INT]] EOF]";
    let error = |at| {
        let code = decl::parse("+", id).diagnostics[0].code();
        Diagnostic::new(code, Span::new(id, TextRange::new(at, at + 3)), "wrong")
    };
    let parse = Parse {
        tree: common::build(file.text(), whole),
        diagnostics: vec![error(12), error(8)],
    };
    let refusal = Refusal::SyntaxError {
        at: TextRange::new(8, 11),
    };
    assert_eq!(format(file, &parse), Err(refusal));
    assert_eq!(refusal.to_string(), "the file has a syntax error at byte 8");
}

#[test]
fn a_tree_with_an_error_is_refused() {
    let node = common::root(
        "let a = 1\n) 2\nlet b = 2",
        "PROGRAM[ITEM[LET_DECL[LET_KW LOWER EQ INT]] NEWLINE ERROR[R_PAREN INT] NEWLINE \
         ITEM[LET_DECL[LET_KW LOWER EQ INT]] EOF]",
    );
    let at = TextRange::new(10, 13);
    assert_eq!(format_root(&node), Err(Refusal::SyntaxError { at }));
    let mut token = ryo_syntax::tree::GreenBuilder::new();
    token.start_node(ryo_syntax::SyntaxKind::PROGRAM);
    token.token(ryo_syntax::SyntaxKind::ERROR_TOKEN, " ", "\u{1}");
    token.token(ryo_syntax::SyntaxKind::EOF, "\n", "");
    token.finish_node();
    let root = ryo_syntax::tree::SyntaxNode::new_root(token.finish());
    let at = TextRange::new(1, 2);
    assert_eq!(format_root(&root), Err(Refusal::SyntaxError { at }));
}

#[test]
#[should_panic(expected = "another text")]
fn a_parse_of_another_file_is_no_input() {
    let (db, file) = load(b"let a = 1");
    let _ = format(db.file(file), &parse("let a = 2"));
}

/// What the crate's own parser makes of a file with errors is refused,
/// however it marks them.
#[test]
fn what_the_parser_finds_wrong_is_refused() {
    for text in [
        "let",
        "fn f( {}",
        "let a = )",
        "}",
        "let a = \"b",
        "type T { a: }",
        "let a = <p>",
    ] {
        let (db, file) = load(text.as_bytes());
        let parse = decl::parse(text, file);
        let refusal = format(db.file(file), &parse);
        assert!(
            matches!(refusal, Err(Refusal::SyntaxError { .. })),
            "{text}"
        );
    }
}
