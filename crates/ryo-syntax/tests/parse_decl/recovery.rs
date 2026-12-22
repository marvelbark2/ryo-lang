//! What the parser does with a text that is wrong: it keeps the whole text,
//! reports one mistake once, and reads what stands around it.

use crate::common::check::{errors, parse_file, rules};
use crate::common::decls;
use crate::support::{FILE, one_report, wrong_tree};
use proptest::prelude::*;
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::ast::{AstNode, Declaration, Program};

/// A mistake in one declaration is one report, and the next is read.
#[test]
fn the_next_declaration_is_read() {
    for (text, rule, at) in [
        ("let a", "G-program", "\n"),
        ("let a: = 1", "G-program", "="),
        ("let a int = 1", "G-program", "int"),
        ("type A", "G-program", "\n"),
        ("type A =)", "G-program", ")"),
        ("type A = int int", "G-program", "int"),
        ("type A = map(1..2,)", "G-program", ")"),
        ("type A { b: int c: int, d: int }", "G-program", "c"),
        ("type A { fn b() {}, c: int }", "G-program", "b"),
        (
            "type A {\n  b: int\n  c(d: int)\n  e: int\n}",
            "G-program",
            "(",
        ),
        ("enum A { b, , c }", "G-program", ","),
        ("error A -> b", "G-program", "b"),
        ("table A { b: int, key(b), c: int }", "G-program", "("),
        ("table A { policy = 1 }", "G-program", "="),
        ("get => a", "G-program", "=>"),
        ("get \"/a\" -> b", "G-program", "->"),
        ("get \"/a\"(b: int = ) => c", "G-program", ")"),
        (
            "group { get \"/a\" => b; c; get \"/d\" => e }",
            "G-program",
            "c",
        ),
        (
            "client a { get \"/b\"; fn c() = get \"/d\" }",
            "G-program",
            "get",
        ),
        ("on A", "G-program", "\n"),
        ("on => a", "G-program", "=>"),
        ("type A { B: int }", "R-2.4-3", "B"),
        ("type A = [b]", "R-2.4-3", "b"),
        ("type A = B<myType>", "R-2.4-2", "myType"),
        ("get \"/a\" => getUser", "R-2.4-2", "getUser"),
        ("table myTable as \"a\" { b: int }", "R-2.4-2", "myTable"),
        (
            "table A { b: int via myOwner as \"c\" }",
            "R-2.4-2",
            "myOwner",
        ),
        ("client myShop with { a: 1 } {}", "R-2.4-2", "myShop"),
        ("context a: b.myUser {}", "R-2.4-2", "myUser"),
        ("get \"/a\" => b.getUser", "R-2.4-2", "getUser"),
        ("type A = b.@{ c }", "R-2.2-T1-1", "@"),
        ("type A { [b: int], c: int }", "G-program", "["),
        ("ws \"/a\" => {}", "R-3.3-4", "=>"),
        ("cached type A {\n  b: int\n}", "R-2.5-P2", "cached"),
    ] {
        let text = format!("{text}\npub type Last = int\n");
        one_report(FILE, &text, rule, at);
        let program = Program::cast(parse_file(&text).syntax()).expect("a program");
        let Some(Declaration::TypeDecl(last)) =
            program.items().last().and_then(|i| i.declaration())
        else {
            panic!("{text:?}: the next declaration is read");
        };
        assert_eq!(last.name().expect("its name").text(), "Last");
    }
}

/// A list of types that is never closed is one report. It takes the rest of
/// the text, for no line ends between `<` and `>` where one stands for a `,`.
#[test]
fn angle_brackets_that_are_not_closed_are_one_report() {
    for text in [
        "let a: map<str, int = 1\nlet b = 2",
        "fn f(a: stream<int) {}",
        "type A = B<C\ntype D = E\n",
        "type A<T = int\ntype B = C\n",
    ] {
        assert_eq!(rules(&parse_file(text)), ["G-program"].into(), "{text:?}");
    }
    one_report(FILE, "let a: map<str, int = 1\nlet b = 2", "G-program", "=");
}

/// Where the tokens of a mistake stand.
#[test]
fn what_is_wrong_stands_in_a_node_of_its_own() {
    wrong_tree(
        "type A {\n  b: int c\n  d: E\n}",
        "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE FIELD[LOWER COLON LOWER] ERROR[LOWER] \
         NEWLINE FIELD[LOWER COLON UPPER] NEWLINE R_BRACE]]]",
    );
    // A word that is no type stands before the node of what follows it.
    wrong_tree(
        "type A = list<int>?",
        "ITEM[TYPE_DECL[TYPE_KW UPPER EQ ERROR[LOWER] \
         TYPE[NAMED_TYPE[TYPE_ARGS[LT LOWER GT]] QUESTION]]]",
    );
    wrong_tree(
        "type A = a.b",
        "ITEM[TYPE_DECL[TYPE_KW UPPER EQ QUAL_UPPER[LOWER DOT ERROR[LOWER]]]]",
    );
    // One missing token is read past, and what is wrong ends its list.
    wrong_tree(
        "error A(b int, (c)) -> 400",
        "ITEM[ERROR_DECL[ERROR_KW UPPER L_PAREN PARAMS[PARAM[LOWER LOWER] COMMA \
         ERROR[L_PAREN LOWER R_PAREN]] R_PAREN THIN_ARROW INT]]",
    );
    // A name that the lexer rejected keeps its place.
    wrong_tree(
        "error A(myArg: int) -> 400",
        "ITEM[ERROR_DECL[ERROR_KW UPPER L_PAREN PARAMS[ERROR_TOKEN PARAM[COLON LOWER]] R_PAREN \
         THIN_ARROW INT]]",
    );
    wrong_tree(
        "enum A { b(myArg) }",
        "ITEM[ENUM_DECL[ENUM_KW UPPER L_BRACE \
         CASE[LOWER L_PAREN PARAMS[ERROR_TOKEN] R_PAREN] R_BRACE]]",
    );
}

/// A text without one of its tokens, or with one twice, is kept whole.
#[test]
fn a_text_with_a_token_less_or_more_is_kept() {
    for d in &decls::DECLS {
        let whole = parse_file(d.text);
        for token in whole.syntax().tokens().filter(|t| t.kind() != K::EOF) {
            let range = token.text_range().to_usize();
            let mut less = d.text.to_owned();
            less.replace_range(range.clone(), "");
            let mut more = d.text.to_owned();
            more.insert_str(range.end, &format!(" {}", token.text()));
            for text in [less, more] {
                assert_eq!(parse_file(&text).syntax().full_text(), text);
            }
        }
    }
}

/// Tokens of declarations and types, and some of everything else.
const PIECES: [&str; 72] = [
    "use ", "pub ", "private ", "cached ", "let ", "fn ", "type ", "enum ", "error ", "table ",
    "get ", "ws ", "group ", "context ", "job ", "on ", "client ", "test ", "with ", "as ", "via ",
    "key ", "index", "unique", "policy ", "read ", "require ", "else ", "in ", "if ", "a", "b",
    "int", "map", "A", "B", "_", "myName", "MAX_SIZE", "1", "1.5", "30s", "\"/a\"", "\"a{b}\"",
    "'a'", "re\"a\"", "\"", "(", ")", "[", "]", "{", "}", "<", ">", "<b>", "</b>", ".", "..",
    "...", ".{", ",", ":", ";", "=", "=>", "->", "?", "-", "\n", " ", "/// a\n",
];

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 2_000,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Any text is parsed to its end, and the tree prints it back. A text
    /// with an `ERROR` node or an `ERROR_TOKEN` has a report, and reports lie
    /// in the text.
    #[test]
    fn any_tokens_are_kept(pieces in proptest::collection::vec(0..PIECES.len(), 0..60)) {
        let text: String = pieces.iter().map(|&i| PIECES[i]).collect();
        let parse = parse_file(&text);
        let root = parse.syntax();
        prop_assert_eq!(root.full_text(), &text);
        prop_assert_eq!(root.kind(), K::PROGRAM);
        prop_assert!(parse.diagnostics.iter().all(|d| d.span().range.end() as usize <= text.len()));
        let wrong = root.descendants_with_tokens().any(|e| {
            matches!(e.kind(), K::ERROR | K::ERROR_TOKEN)
        });
        prop_assert!(!wrong || !parse.diagnostics.is_empty());
        prop_assert_eq!(errors(&parse), errors(&parse_file(&text)));
    }
}
