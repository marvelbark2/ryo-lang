//! What is asked of [`format`]: which files are refused, what stays of the
//! bytes that are not in the tree, and a tree that no parser made.

use ryo_base::{Diagnostic, Edit, FileId, SourceDb, Span, TextRange};
use ryo_syntax::fmt::{Refusal, format, format_root};
use ryo_syntax::parse::{Parse, decl};

use super::common;
use super::grammar;
use super::steps::rewrite;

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

/// The mark is no part of the text of a file (§2.1), and none of what is
/// returned: who writes the file writes it first.
#[test]
fn a_byte_order_mark_stays() {
    assert_eq!(formatted(b"\xef\xbb\xbflet a=1"), "let a = 1\n");
    assert_eq!(formatted(b"\xef\xbb\xbf"), "");
    // `rewrite` does what the documentation says is to be done for a file.
    for (file, written) in [
        ("let a=1", "let a = 1\n"),
        ("\u{feff}let a=1", "\u{feff}let a = 1\n"),
        ("\u{feff}let a = 1\n", "\u{feff}let a = 1\n"),
        ("\u{feff}\r\n// a \r\n", "\u{feff}// a\n"),
        ("\u{feff}", "\u{feff}"),
    ] {
        let found = rewrite(file.as_bytes()).expect("a file without an error");
        assert_eq!(String::from_utf8(found).as_deref(), Ok(written));
    }
}

/// An editor puts the result in the place of the whole text, in a buffer that
/// may have a mark.
#[test]
fn the_result_is_an_edit_of_the_whole_text() {
    for bytes in [&b"let a=1"[..], b"\xef\xbb\xbflet a=1"] {
        let (db, id) = load(bytes);
        let file = db.file(id);
        let text = format(file, &decl::parse(file.text(), id)).expect("no error");
        let edits = [Edit::replace(file.full_span(), text.clone())];
        let changed = db.apply_edits(&edits).expect("one edit of one file");
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].1, "let a = 1\n");
        assert!(decl::parse(&changed[0].1, id).diagnostics.is_empty());
    }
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

/// A tree without an error is formatted though the parser would not make it:
/// here a return type without parameters, and an arrow without a type.
#[test]
fn a_header_that_lacks_a_part() {
    let node = common::root(
        "fn f->[A]{}",
        "PROGRAM[ITEM[FN_DECL[FN_KW LOWER THIN_ARROW LIST_TYPE[L_BRACK UPPER R_BRACK] \
         BLOCK[L_BRACE R_BRACE]]] EOF]",
    );
    assert_eq!(format_root(&node).as_deref(), Ok("fn f -> [A] {}\n"));
    let node = common::root(
        "A?\nfn f()->\nB?",
        "PROGRAM[ITEM[TYPE_DECL[TYPE[UPPER QUESTION]]] NEWLINE \
         ITEM[FN_DECL[FN_KW LOWER L_PAREN R_PAREN THIN_ARROW]] NEWLINE \
         ITEM[TYPE_DECL[TYPE[UPPER QUESTION]]] EOF]",
    );
    let text = format_root(&node);
    assert_eq!(text.as_deref(), Ok("A?\nfn f() ->;\nB?\n"));
}

#[test]
#[should_panic(expected = "another text")]
fn a_parse_of_another_file_is_no_input() {
    let (db, file) = load(b"let a = 1");
    let _ = format(db.file(file), &parse("let a = 2"));
}

/// What the crate's own parser makes of a file with errors is refused, however
/// it marks them: also if the grammar has such a text and only another rule is
/// broken.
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
        // A route of this kind has a body of its own (§3.3(4)).
        "ws \"/a\" => b",
        // The two names of an element differ (§3.7(2)).
        "let a = <b></c>",
        // A string that may have no holes has one (§3.3(5)).
        "test \"a {b}\" { c }",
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
