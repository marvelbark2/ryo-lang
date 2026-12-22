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
        // The `>` that ends a type leaves no line unfinished (§2.9(2)).
        ("cached type A = stream<int>", "R-2.5-P2", "cached"),
        ("pub cached type A = B<C<D>>", "R-2.5-P2", "cached"),
        // The one that compares does.
        ("cached let a = b >\n  c", "R-2.5-P2", "cached"),
        // A name that the lexer rejected is the one type in the parentheses.
        ("type A = (myType)", "R-2.4-2", "myType"),
        ("let a: [(myType)?] = 1", "R-2.4-2", "myType"),
        ("type A = (myType<B>)", "R-2.4-2", "myType"),
        ("type A = (@)", "R-2.2-T1-1", "@"),
        ("type A = fn(int, str) -> bool", "R-2.5-1", "fn"),
        ("type A = fn() -> int", "R-2.5-1", "fn"),
        // Where the one type is missing no `->` is missed as well.
        ("type A = (1)", "G-program", "1"),
        ("type A = (=)?", "G-program", "="),
        // A word before the `:`, whatever it means elsewhere.
        ("type A { id id: int }", "G-program", "id"),
        ("type A { a B: int, c: int }", "G-program", "B"),
        ("table A { key key: int key }", "G-program", "key"),
        ("table A { a unique: int unique }", "G-program", "unique"),
        ("error A(a int: int) -> 400", "G-program", "int"),
        ("error A(a id: [int]) -> 400", "G-program", "id"),
        // A string where a verb must stand is not judged as a path.
        ("client a { fn b() = \"c\" }", "G-program", "\"c\""),
        ("client a { fn b() = fetch \"c\" }", "G-program", "fetch"),
        (
            "client a { fn b() \"c\" = get \"/d\" }",
            "G-program",
            "\"c\"",
        ),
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
    wrong_tree(
        "type A = (myType)?",
        "ITEM[TYPE_DECL[TYPE_KW UPPER EQ \
         TYPE[TYPE_ATOM[L_PAREN ERROR_TOKEN R_PAREN] QUESTION]]]",
    );
    // Of two types only a function can be made.
    wrong_tree(
        "type A = (myType, int)",
        "ITEM[TYPE_DECL[TYPE_KW UPPER EQ FN_TYPE[L_PAREN ERROR_TOKEN COMMA LOWER R_PAREN]]]",
    );
    wrong_tree(
        "type A = (myType",
        "ITEM[TYPE_DECL[TYPE_KW UPPER EQ TYPE_ATOM[L_PAREN ERROR_TOKEN]]]",
    );
    wrong_tree(
        "table A { b: id via myOwner C }",
        "ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE \
         COLUMN[LOWER COLON LOWER COLUMN_MOD[VIA_KW ERROR_TOKEN]] ERROR[UPPER] R_BRACE]]",
    );
}

/// What follows a word that is wrong is read as it is after a right one.
#[test]
fn a_wrong_word_leaves_what_follows_it() {
    for (text, shape) in [
        (
            "table A { key key: int key }",
            "TABLE_DECL[TABLE_KW UPPER L_BRACE \
             COLUMN[LOWER ERROR[LOWER] COLON LOWER KEY_KW] R_BRACE]",
        ),
        (
            "type A = fn(int) -> str",
            "TYPE_DECL[TYPE_KW UPPER EQ ERROR[FN_KW] \
             FN_TYPE[L_PAREN LOWER R_PAREN THIN_ARROW LOWER]]",
        ),
        // Without a `(` after it the word stands for the name of the type.
        (
            "type A = fn<int>",
            "TYPE_DECL[TYPE_KW UPPER EQ ERROR[FN_KW] NAMED_TYPE[TYPE_ARGS[LT LOWER GT]]]",
        ),
        // Before a `.` a word stands for a module.
        (
            "type A = _.B<C>",
            "TYPE_DECL[TYPE_KW UPPER EQ NAMED_TYPE[QUAL_UPPER[ERROR[UNDERSCORE] DOT UPPER] \
             TYPE_ARGS[LT UPPER GT]]]",
        ),
        (
            "on a.if.B => c",
            "ON_DECL[ON_KW QUAL_UPPER[LOWER DOT ERROR[IF_KW] DOT UPPER] FAT_ARROW \
             QUAL_LOWER[LOWER]]",
        ),
    ] {
        wrong_tree(text, &format!("ITEM[{shape}]"));
        let errors = errors(&parse_file(text));
        assert_eq!(errors.len(), 1, "{text:?}: {errors:?}");
    }
}

/// The arguments, parameters and members after a name that is wrong are
/// there, and a word of a table begins its declaration unless a `:` follows
/// it (§3.9(9)).
#[test]
fn the_parts_of_what_is_wrong_have_their_nodes() {
    let parse = parse_file("type A = int(myMin: 1, b: 2)");
    let args = parse.syntax().descendants();
    assert_eq!(args.filter(|n| n.kind() == K::REFINE_ARG).count(), 2);
    // Without a `:` a name that the lexer rejected is the type.
    wrong_tree(
        "type A { b myType C, d: E }",
        "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE FIELD[LOWER ERROR_TOKEN] ERROR[UPPER] COMMA \
         FIELD[LOWER COLON UPPER] R_BRACE]]]",
    );
    wrong_tree(
        "table A { index?: B }",
        "ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE INDEX_DECL[INDEX_KW] \
         ERROR[QUESTION COLON UPPER] R_BRACE]]",
    );
}

/// A report says what would be right at its place.
#[test]
fn a_report_says_what_was_expected() {
    for (text, expected) in [
        ("type A<T", "`>`"),
        ("type A = B<C", "`>`"),
        ("error A(b: int", "`)`"),
        ("use a.{ b", "`}`"),
        ("type A = B()", "a range, a `re` literal or a name"),
        ("get \"/a\"", "a block or `=>`"),
        ("enum A { b() }", "a parameter"),
        ("client a { fn b() = 1 }", "an HTTP verb"),
    ] {
        let parse = parse_file(text);
        let message = parse.diagnostics[0].message();
        let begin = format!("expected {expected}");
        assert!(message.starts_with(&begin), "{text:?}: {message}");
    }
    // A `ws` route has no function (§3.3(4)), so none is asked for.
    let parse = parse_file("ws \"/a\"");
    assert!(!parse.diagnostics[0].message().contains("=>"));
}

/// A word is read past only if what follows it is what was meant. Where it
/// is not, one mistake still names one rule.
#[test]
fn a_wrong_word_before_no_type_names_one_rule() {
    for (text, expected) in [
        // The type alone is missing.
        ("get \"/a\"(b: in .c) {}", "R-2.5-1"),
        ("type A = it.b", "R-2.5-1"),
        ("type A = _.b", "R-2.4-1"),
        // The `:` and the word before it have changed places.
        ("table A { b id: key }", "G-program"),
        ("get \"/a\"(b str: in d) {}", "G-program"),
        ("error A(b int:, c: str) -> 400", "G-program"),
    ] {
        let found = rules(&parse_file(text));
        let one = !found.is_empty() && found.iter().all(|r| *r == expected);
        assert!(one, "{text:?}: {found:?}");
    }
    // The parameters of a function type have no names.
    let found = errors(&parse_file("type A { a: fn(b: int, c: str) -> bool }"));
    assert_eq!(found[0], ("R-2.5-1", "fn".to_owned()));
    assert_eq!(found.len(), 2, "{found:?}");
}

/// Where no parameter was read there is no node for the parameters.
#[test]
fn parameters_that_are_missing_make_no_node() {
    for (text, shape) in [
        (
            "enum A { b(}",
            "ENUM_DECL[ENUM_KW UPPER L_BRACE CASE[LOWER L_PAREN] R_BRACE]",
        ),
        (
            "enum A { b()}",
            "ENUM_DECL[ENUM_KW UPPER L_BRACE CASE[LOWER L_PAREN R_PAREN] R_BRACE]",
        ),
        ("error A(", "ERROR_DECL[ERROR_KW UPPER L_PAREN]"),
        (
            "group { get \"/\"( }",
            "GROUP_DECL[GROUP_KW L_BRACE ROUTE_DECL[GET_KW PATH L_PAREN] R_BRACE]",
        ),
    ] {
        wrong_tree(text, &format!("ITEM[{shape}]"));
    }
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
