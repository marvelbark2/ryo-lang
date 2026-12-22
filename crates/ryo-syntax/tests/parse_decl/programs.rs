//! Programs and items (§3.2), the words before a declaration (§3.3(1),
//! §2.5) and the exported entry.

use crate::common::check::{assert_files, assert_rules, errors, parse_file, rules};
use crate::support::{FILE, one_report, wrong_tree};
use ryo_base::SourceDb;
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::ast::{AstElement, AstNode, Declaration, Program};
use ryo_syntax::lex::Lexer;
use ryo_syntax::parse::{Parser, decl, recover};
use ryo_syntax::token::LexContext;

/// The fourteen kinds of declaration (§3.2), each with the word it begins
/// with, and whether it takes `pub` and `private` (§3.3(1)). Routes stand
/// here with each of their verbs.
const KINDS: [(&str, &str, bool); 19] = [
    ("use", "use a", false),
    ("let", "let a = 1", true),
    ("fn", "fn a() {}", true),
    ("type", "type A = int", true),
    ("enum", "enum A { b }", true),
    ("error", "error A -> 400", true),
    ("table", "table A {}", true),
    ("get", "get \"/a\" => b", false),
    ("post", "post \"/a\" => b", false),
    ("put", "put \"/a\" => b", false),
    ("patch", "patch \"/a\" => b", false),
    ("delete", "delete \"/a\" => b", false),
    ("ws", "ws \"/a\" {}", false),
    ("group", "group {}", false),
    ("context", "context a: A {}", true),
    ("job", "job a() {}", true),
    ("on", "on A => b", false),
    ("client", "client a {}", true),
    ("test", "test \"a\" {}", false),
];

/// §3.2: a file may be empty, and separators may stand before, between and
/// after its items, any number of them.
#[test]
fn a_file_is_items_between_separators() {
    assert_files(&[
        ("", ""),
        ("  // nothing but a comment\n", ""),
        (";", "SEMICOLON"),
        (";;\n;", "SEMICOLON SEMICOLON NEWLINE SEMICOLON"),
        ("use a", "ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER]]]"),
        (
            "use a\n\n\nuse b;use c;\n",
            "ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER]]] NEWLINE \
             ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER]]] SEMICOLON \
             ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER]]] SEMICOLON NEWLINE",
        ),
        (
            ";use a",
            "SEMICOLON ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER]]]",
        ),
    ]);
}

/// §3.2: a separator stands between two items.
#[test]
fn two_items_on_a_line_need_a_separator() {
    one_report(FILE, "use a use b", "G-program", "use");
    one_report(FILE, "type A = int type B = str", "G-program", "type");
    one_report(FILE, "type A = int, type B = str", "G-program", ",");
}

/// §3.2: `DOC` comments and the word of visibility belong to the item.
#[test]
fn an_item_holds_its_documentation_and_its_visibility() {
    assert_files(&[
        (
            "/// One.\n/// Two.\ntype A = int\n",
            "ITEM[DOC DOC TYPE_DECL[TYPE_KW UPPER EQ LOWER]] NEWLINE",
        ),
        (
            "/// One.\npub type A = int",
            "ITEM[DOC PUB_KW TYPE_DECL[TYPE_KW UPPER EQ LOWER]]",
        ),
        (
            "private error A -> 404",
            "ITEM[PRIVATE_KW ERROR_DECL[ERROR_KW UPPER THIN_ARROW INT]]",
        ),
        (
            "use a\n// not one\n/// One.\nuse b",
            "ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER]]] NEWLINE \
             ITEM[DOC USE_DECL[USE_KW MODULE_PATH[LOWER]]]",
        ),
    ]);
}

/// §2.3(2), §3.2: only an item has documentation. Before anything else a
/// `///` comment is a comment, in a declaration and at the end of the file.
#[test]
fn documentation_stands_before_an_item_alone() {
    assert_files(&[
        (
            "client a {\n  /// b\n  fn b() = get \"/\"\n}\n/// c\n",
            "ITEM[CLIENT_DECL[CLIENT_KW LOWER L_BRACE \
             CLIENT_FN[FN_KW LOWER L_PAREN R_PAREN EQ GET_KW PATH] NEWLINE R_BRACE]] NEWLINE",
        ),
        (
            "group {\n  /// b\n  get \"/b\" => c\n}",
            "ITEM[GROUP_DECL[GROUP_KW L_BRACE \
             ROUTE_DECL[GET_KW PATH FAT_ARROW QUAL_LOWER[LOWER]] NEWLINE R_BRACE]]",
        ),
        (
            "type A {\n  /// b\n  b: int\n}",
            "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE \
             FIELD[LOWER COLON LOWER] NEWLINE R_BRACE]]]",
        ),
    ]);
}

/// §3.2: what is no declaration is no item, such as a statement.
#[test]
fn what_is_no_declaration_is_no_item() {
    for text in [
        "a",
        "a + b",
        "a()",
        "return 1",
        "if a { b }",
        "for a in b { c }",
        "require a else \"b\"",
        "var a = 1",
        "1",
        "\"a\"",
        "{ a }",
        "User",
        "with { a: 1 }",
        "index(a)",
        "policy read = a",
        "}",
        ")",
        "_",
        "in a",
    ] {
        assert_eq!(
            rules(&parse_file(text)),
            ["G-program"].into(),
            "{text:?} alone"
        );
        let then = format!("{text}\ntype A = int\n");
        let parse = parse_file(&then);
        assert_eq!(rules(&parse), ["G-program"].into(), "{then:?}");
        let program = Program::cast(parse.syntax()).expect("a program");
        assert!(
            matches!(
                program.items().last().and_then(|i| i.declaration()),
                Some(Declaration::TypeDecl(_))
            ),
            "{then:?}: the declaration after it is read"
        );
    }
}

/// §3.3(1): the declarations that take `pub` and `private`, and those that
/// take neither. The report is at the word, and the declaration is read.
#[test]
fn visibility_is_for_some_declarations() {
    for visibility in ["pub", "private"] {
        for (word, text, takes) in KINDS {
            let text = format!("{visibility} {text}");
            let parse = parse_file(&text);
            let expected: &[_] = if takes {
                &[]
            } else {
                &[("R-3.3-1", visibility.to_owned())]
            };
            assert_eq!(errors(&parse), expected, "{text}");
            let program = Program::cast(parse.syntax()).expect("a program");
            let item = program.items().next().expect("an item");
            assert_eq!(
                item.visibility().map(|v| v.text().to_owned()),
                Some(visibility.to_owned())
            );
            let declaration = item.declaration().expect("a declaration");
            assert!(
                declaration.to_string().trim_start().starts_with(word),
                "{text}"
            );
        }
    }
}

/// §3.2: one word of visibility, before the declaration and on its line.
#[test]
fn a_visibility_needs_its_declaration() {
    one_report(FILE, "pub", "G-program", "");
    one_report(FILE, "private\n", "G-program", "\n");
    one_report(FILE, "pub pub type A = int", "G-program", "pub");
    one_report(FILE, "pub private type A = int", "G-program", "private");
    one_report(FILE, "pub user: int", "G-program", "user");
    one_report(FILE, "type pub A = int", "R-2.4-3", "pub");
    wrong_tree(
        "pub\ntype A = int",
        "ITEM[PUB_KW] NEWLINE ITEM[TYPE_DECL[TYPE_KW UPPER EQ LOWER]]",
    );
}

/// §2.5: `cached` in the position of a header word names the release it is
/// kept for, once, and its declaration is not judged.
#[test]
fn cached_is_kept_for_a_later_release() {
    for text in [
        "cached fn f() {}",
        "cached",
        "cached fn f() {\n  1 +\n}",
        "pub cached fn f() {}",
        "private cached type a = ?",
        "cached: int",
        "/// Doc.\ncached get \"/a\" => b",
    ] {
        one_report(FILE, text, "R-2.5-P2", "cached");
        let parse = parse_file(text);
        assert!(
            parse.diagnostics[0].message().contains("1.2"),
            "the message names the release"
        );
        one_report(FILE, &format!("{text}\nuse b\n"), "R-2.5-P2", "cached");
    }
    wrong_tree(
        "pub cached type A { a: int }\nuse b",
        "ITEM[PUB_KW ERROR[LOWER LOWER UPPER L_BRACE LOWER COLON LOWER R_BRACE]] NEWLINE ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER]]]",
    );
}

/// §3.2: an item begins with the word of its declaration, and the word is
/// final: what follows it does not make it a name.
#[test]
fn the_first_word_decides() {
    assert_rules(&[
        (FILE, "get()", "G-program"),
        (FILE, "type = 1", "G-program"),
        (FILE, "error(a)", "G-program"),
        (FILE, "test.run()", "G-program"),
        (FILE, "table", "G-program"),
        (FILE, "group: int", "G-program"),
    ]);
}

/// What one declaration asks of the lexer ends with it: the context at the
/// end of a file is that of its beginning.
#[test]
fn no_declaration_leaves_its_context() {
    for text in [
        "",
        "cached type A = B<C>",
        "cached",
        "pub cached type",
        "type A<T> = B<T>",
        "type A<",
        "get \"/a\" => b",
        "get",
        "group \"/a\" {}",
        "group {",
        "client a { fn b() = get \"/c\" }",
        "client a { fn b() = \"c\" }",
    ] {
        let file = SourceDb::new().add("a.ryo", text).expect("a file");
        let mut p = Parser::new(Lexer::new(text), file, recover::CONFIG);
        decl::program(&mut p);
        assert_eq!(p.context(), LexContext::Code, "{text:?}");
        assert_eq!(p.finish().syntax().full_text(), text);
    }
}

/// Each item is built into the tree as it ends (`decl::program`): what the
/// parser holds besides the tree does not grow with the file.
#[test]
fn a_file_is_built_item_by_item() {
    let beside = |n: usize| {
        let text = "use a.b.{ C, d }\ntype A = int\n\n".repeat(n);
        let file = SourceDb::new().add("a.ryo", &text).expect("a file");
        let mut p = Parser::new(Lexer::new(&text), file, recover::CONFIG);
        decl::program(&mut p);
        let (parse, peak) = p.finish_with_peak();
        assert_eq!(errors(&parse), []);
        peak.saturating_sub(parse.syntax().tree().heap_bytes())
    };
    let few = beside(1_000);
    for n in [10_000, 30_000] {
        let many = beside(n);
        assert!(
            many <= few + 64 * 1024,
            "{n} times: {many}, {few} for 1,000"
        );
    }
}

/// The exported entry reads a text as the declarations of a file: signatures
/// with the body `{}`, as a manifest holds them. No table of names is there,
/// so what the signatures name is not asked for.
#[test]
fn the_entry_reads_a_text_as_declarations() {
    let text = "\
/// The greater of two values.
pub fn max<T>(a: T, b: T) -> T {}
pub fn find(id: id, with: str = \"\") -> Missing? {}
pub type Page<T> { items: [T], next?: str }
pub enum Order { asc, desc }
pub error NotFound(what: str) -> 404
";
    let mut db = SourceDb::new();
    db.add("a.ryo", "use a\n").expect("a file");
    let file = db.add("manifest.ryo", text).expect("a file");
    let parse = decl::parse(text, file);
    assert_eq!(errors(&parse), []);
    let program = Program::cast(parse.syntax()).expect("a program");
    let words: Vec<_> = program
        .items()
        .map(|i| {
            assert!(i.visibility().is_some());
            let declaration = i.declaration().expect("a declaration");
            declaration.syntax_element().kind()
        })
        .collect();
    assert_eq!(
        words,
        [
            K::FN_DECL,
            K::FN_DECL,
            K::TYPE_DECL,
            K::ENUM_DECL,
            K::ERROR_DECL
        ]
    );
    let docs = program.items().next().expect("an item").docs().count();
    assert_eq!(docs, 1);

    // Its reports are in the file that the caller names.
    let wrong = decl::parse("fn a( {}", file);
    assert!(!wrong.diagnostics.is_empty());
    assert!(wrong.diagnostics.iter().all(|d| d.span().file == file));
    // And the tree holds the text all the same.
    assert_eq!(wrong.syntax().full_text(), "fn a( {}");
}
