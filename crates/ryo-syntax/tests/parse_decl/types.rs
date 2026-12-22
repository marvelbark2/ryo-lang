//! Types (§3.4) and what tells their forms apart (§3.9).

use crate::common::check::{Rule, assert_files, assert_rules, assert_trees, parse_file, rules};
use crate::support::{FILE, TY, TYPE, one_report};
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::ast::{AstNode, AstToken, Builtin, Declaration, Program, Type};
use ryo_syntax::lex::Lexer;
use ryo_syntax::parse::{Parser, recover, types};
use ryo_syntax::token::LexContext;

/// The words of `builtin` (§3.4).
const BUILTINS: [&str; 17] = [
    "bool", "int", "decimal", "float", "str", "bytes", "time", "date", "duration", "id", "json",
    "html", "secret", "map", "stream", "query", "void",
];

/// `type_name`: a built-in type's word, or a name with a capital letter and
/// the modules before it.
#[test]
fn a_name_is_a_type() {
    assert_trees(&[
        (TY, "User", "UPPER"),
        (TY, "a.User", "QUAL_UPPER[LOWER DOT UPPER]"),
        (
            TY,
            "a.b.c.User",
            "QUAL_UPPER[LOWER DOT LOWER DOT LOWER DOT UPPER]",
        ),
        (TY, "id.User", "QUAL_UPPER[LOWER DOT UPPER]"),
        (TY, "a.id.User", "QUAL_UPPER[LOWER DOT LOWER DOT UPPER]"),
        (TY, "id\n.User", "QUAL_UPPER[LOWER DOT UPPER]"),
    ]);
    assert_rules(&[
        (TYPE, "", "G-program"),
        (TYPE, "1", "G-program"),
        (TYPE, "\"a\"", "G-program"),
        (TYPE, "?", "G-program"),
        (TYPE, "->", "G-program"),
        (TYPE, "a.", "G-program"),
        (TYPE, "User.", "G-program"),
        (TYPE, "User.Item", "G-program"),
        (TYPE, "User.item", "G-program"),
        (TYPE, "a.b.", "G-program"),
        (TYPE, "a", "R-2.4-3"),
        (TYPE, "a.b", "R-2.4-3"),
        (TYPE, "a.int", "R-2.4-3"),
        (TYPE, "_", "R-2.4-1"),
        (TYPE, "a._", "R-2.4-1"),
        (TYPE, "if", "R-2.5-1"),
        (TYPE, "it", "R-2.5-1"),
        (TYPE, "null", "R-2.5-1"),
        (TYPE, "true?", "R-2.5-1"),
        // After a `.` a reserved word breaks the grammar alone.
        (TYPE, "a.if", "G-program"),
        (TYPE, "myType", "R-2.4-2"),
        (TYPE, "a.myType", "R-2.4-2"),
        (TYPE, "myModule.b.C", "R-2.4-2"),
        (TYPE, "MY_TYPE?", "R-2.4-2"),
    ]);
}

/// The lexer reads what follows a type as the caller asked for it: the
/// context, the brackets and the depth are the caller's again after each of
/// the three functions that others call, also when the text is wrong.
#[test]
fn the_context_of_the_caller_comes_back() {
    type Reader<'a> = Parser<Lexer<'a>>;
    type Seam = fn(&mut Reader) -> bool;
    let seams: [Seam; 3] = [
        |p| types::ty(p),
        |p| types::type_name(p),
        |p| types::qual_upper(p),
    ];
    let file = ryo_base::SourceDb::new().add("a.ryo", "").expect("a file");
    for text in [
        "a.B",
        "map<str, [B]>(1.., c: d > 1)? = 1",
        "(A, { b?: C }) -> D.{ e? .{ f }, ...G }",
        "",
        "= 1",
        "a.",
        "if.B",
        "fn(A) -> B",
        "map<1, >",
        "(myType)",
        "A(..)",
        "A.{ 1 }",
        "A. { b }",
    ] {
        for open in ["", "(", "[", "{"] {
            let text = format!("{open}{text}");
            for context in [
                LexContext::Code,
                LexContext::Operand,
                LexContext::Type,
                LexContext::Path,
            ] {
                for seam in seams {
                    let mut p = Parser::new(Lexer::new(&text), file, recover::CONFIG);
                    let root = p.start();
                    if !open.is_empty() {
                        p.bump();
                    }
                    p.set_context(context);
                    let (bracket, depth) = (p.innermost_bracket(), p.depth());
                    seam(&mut p);
                    let after = (p.context(), p.innermost_bracket(), p.depth());
                    assert_eq!(after, (context, bracket, depth), "{text:?}");
                    while !p.at_eof() {
                        p.bump();
                    }
                    p.bump();
                    root.complete(&mut p, K::PROGRAM);
                    assert_eq!(p.finish().syntax().full_text(), text);
                }
            }
        }
    }
}

/// §3.4: the seventeen words name types where a type stands, and the parser
/// and the accessors know the same ones.
#[test]
fn the_words_of_the_built_in_types() {
    let of = |word: &str| {
        let parse = parse_file(&format!("let a: {word} = 1"));
        let program = Program::cast(parse.syntax()).expect("a program");
        let item = program.items().next().expect("an item");
        let Some(Declaration::LetDecl(it)) = item.declaration() else {
            panic!("a `let` is one")
        };
        let token = parse
            .syntax()
            .tokens()
            .filter(|t| t.kind() == K::LOWER)
            .nth(1)
            .expect("the word");
        let builtin = Builtin::cast(token).is_some();
        (rules(&parse), it.ty(), builtin)
    };
    for word in BUILTINS {
        let (rules, ty, builtin) = of(word);
        assert_eq!(rules, [].into(), "{word}");
        assert!(matches!(ty, Some(Type::Builtin(_))), "{word}");
        assert!(builtin, "{word}");
        // Both take what a named type does (§3.4).
        for text in [
            format!("{word}?"),
            format!("{word}<A>"),
            format!("{word}(1..2)"),
            format!("{word}.{{ a }}"),
            format!("{word}.A"),
        ] {
            assert_eq!(rules_of(TYPE(&text)), [].into(), "{text}");
        }
    }
    for word in [
        "string", "number", "boolean", "any", "list", "object", "ints", "i", "datetime", "error",
        "unit", "never", "self", "integer", "uuid", "text", "void_",
    ] {
        let (rules, ty, builtin) = of(word);
        assert_eq!(rules, ["R-2.4-3"].into(), "{word}");
        assert!(ty.is_none(), "{word}");
        assert!(!builtin, "{word}");
    }
}

fn rules_of(parse: ryo_syntax::parse::Parse) -> std::collections::BTreeSet<&'static str> {
    rules(&parse)
}

/// `type`: one `?`, after everything else.
#[test]
fn a_type_may_be_optional() {
    assert_trees(&[
        (TY, "int?", "TYPE[LOWER QUESTION]"),
        (TY, "a.B?", "TYPE[QUAL_UPPER[LOWER DOT UPPER] QUESTION]"),
        (
            TY,
            "[int?]?",
            "TYPE[LIST_TYPE[L_BRACK TYPE[LOWER QUESTION] R_BRACK] QUESTION]",
        ),
        (TY, "{}?", "TYPE[RECORD_TYPE[L_BRACE R_BRACE] QUESTION]"),
        (
            TY,
            "A<B?>?",
            "TYPE[NAMED_TYPE[UPPER TYPE_ARGS[LT TYPE[UPPER QUESTION] GT]] QUESTION]",
        ),
        (
            TY,
            "(int?)?",
            "TYPE[TYPE_ATOM[L_PAREN TYPE[LOWER QUESTION] R_PAREN] QUESTION]",
        ),
    ]);
    assert_rules(&[
        (TYPE, "int? ?", "G-program"),
        (TYPE, "int??", "G-program"),
        (TYPE, "int?<A>", "G-program"),
        (TYPE, "?int", "G-program"),
    ]);
}

/// `type_args` (§3.9(6)): where a type is read, `<` opens them; one at least,
/// and no `,` after the last. Two closing `>` need no space.
#[test]
fn type_arguments_stand_between_angle_brackets() {
    assert_trees(&[
        (TY, "A<B>", "NAMED_TYPE[UPPER TYPE_ARGS[LT UPPER GT]]"),
        (TY, "A <B>", "NAMED_TYPE[UPPER TYPE_ARGS[LT UPPER GT]]"),
        (
            TY,
            "a.B<int, [c.D], { e: int }>",
            "NAMED_TYPE[QUAL_UPPER[LOWER DOT UPPER] TYPE_ARGS[LT LOWER COMMA \
             LIST_TYPE[L_BRACK QUAL_UPPER[LOWER DOT UPPER] R_BRACK] COMMA \
             RECORD_TYPE[L_BRACE FIELD[LOWER COLON LOWER] R_BRACE] GT]]",
        ),
        (
            TY,
            "map<str, stream<A<B>>>",
            "NAMED_TYPE[LOWER TYPE_ARGS[LT LOWER COMMA NAMED_TYPE[LOWER TYPE_ARGS[LT \
             NAMED_TYPE[UPPER TYPE_ARGS[LT UPPER GT]] GT]] GT]]",
        ),
        // A name in lower case after the `<` begins no tag.
        (
            TY,
            "stream<html>",
            "NAMED_TYPE[LOWER TYPE_ARGS[LT LOWER GT]]",
        ),
        (
            TY,
            "A<() -> int>",
            "NAMED_TYPE[UPPER TYPE_ARGS[LT FN_TYPE[L_PAREN R_PAREN THIN_ARROW LOWER] GT]]",
        ),
    ]);
    assert_rules(&[
        (TYPE, "A<>", "G-program"),
        (TYPE, "A<B", "G-program"),
        (TYPE, "A<B,", "G-program"),
        (TYPE, "A<B,>", "G-program"),
        (TYPE, "A<B C>", "G-program"),
        (TYPE, "A<B>>", "G-program"),
        (TYPE, "A<B><C>", "G-program"),
        (TYPE, "A<1>", "G-program"),
        (TYPE, "[int]<A>", "G-program"),
        (TYPE, "A<b>", "R-2.4-3"),
        (TYPE, "A<b, C>", "R-2.4-3"),
        (TYPE, "A<myType, B>", "R-2.4-2"),
        (TYPE, "myType<B>", "R-2.4-2"),
    ]);
}

/// A type's last `>` ends its line as any last token does (§2.9(2)).
#[test]
fn a_line_ends_after_the_last_angle_bracket() {
    assert_files(&[
        (
            "type A {\n  b: map<str, int>\n  c: stream<D<E>>\n}",
            "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE \
             FIELD[LOWER COLON NAMED_TYPE[LOWER TYPE_ARGS[LT LOWER COMMA LOWER GT]]] NEWLINE \
             FIELD[LOWER COLON NAMED_TYPE[LOWER TYPE_ARGS[LT \
             NAMED_TYPE[UPPER TYPE_ARGS[LT UPPER GT]] GT]]] NEWLINE R_BRACE]]]",
        ),
        (
            "type A = B<C>\ntype D = E",
            "ITEM[TYPE_DECL[TYPE_KW UPPER EQ NAMED_TYPE[UPPER TYPE_ARGS[LT UPPER GT]]]] NEWLINE \
             ITEM[TYPE_DECL[TYPE_KW UPPER EQ UPPER]]",
        ),
    ]);
}

/// `list_type`, and `( )` around a type.
#[test]
fn a_list_and_a_type_in_parentheses() {
    assert_trees(&[
        (TY, "[int]", "LIST_TYPE[L_BRACK LOWER R_BRACK]"),
        (
            TY,
            "[[A]]",
            "LIST_TYPE[L_BRACK LIST_TYPE[L_BRACK UPPER R_BRACK] R_BRACK]",
        ),
        (
            TY,
            "[int](1..3)",
            "LIST_TYPE[L_BRACK LOWER R_BRACK REFINEMENT[L_PAREN RANGE_SPEC[INT DOT_DOT INT] R_PAREN]]",
        ),
        (TY, "(int)", "TYPE_ATOM[L_PAREN LOWER R_PAREN]"),
        (
            TY,
            "((A))",
            "TYPE_ATOM[L_PAREN TYPE_ATOM[L_PAREN UPPER R_PAREN] R_PAREN]",
        ),
        (TY, "[\n  int\n]", "LIST_TYPE[L_BRACK LOWER R_BRACK]"),
    ]);
    assert_rules(&[
        (TYPE, "[]", "G-program"),
        (TYPE, "[int", "G-program"),
        (TYPE, "[int, str]", "G-program"),
        (TYPE, "[int].{ a }", "G-program"),
        (TYPE, "[a]", "R-2.4-3"),
        (TYPE, "(int", "G-program"),
        (TYPE, "(int)(1..2)", "G-program"),
        (TYPE, "(int)<A>", "G-program"),
        (TYPE, "(int).{ a }", "G-program"),
        (TYPE, "([)", "G-program"),
    ]);
}

/// `record_type`: fields between `isep`, one of which may follow the last.
#[test]
fn a_record_type_has_fields() {
    assert_trees(&[
        (TY, "{}", "RECORD_TYPE[L_BRACE R_BRACE]"),
        (
            TY,
            "{ a: int, if?: [B] = c, }",
            "RECORD_TYPE[L_BRACE FIELD[LOWER COLON LOWER] COMMA \
             FIELD[IF_KW QUESTION COLON LIST_TYPE[L_BRACK UPPER R_BRACK] EQ LOWER] COMMA R_BRACE]",
        ),
        (
            TY,
            "{\n  a: int\n  b: { c: int }\n}",
            "RECORD_TYPE[L_BRACE FIELD[LOWER COLON LOWER] NEWLINE FIELD[LOWER COLON \
             RECORD_TYPE[L_BRACE FIELD[LOWER COLON LOWER] R_BRACE]] NEWLINE R_BRACE]",
        ),
    ]);
    assert_rules(&[
        (TYPE, "{ a }", "G-program"),
        (TYPE, "{ a: }", "G-program"),
        (TYPE, "{ a: int; b: int }", "G-program"),
        (TYPE, "{ a: int", "G-program"),
        (TYPE, "{ ...A }", "G-program"),
        (TYPE, "{}<A>", "G-program"),
        (TYPE, "{ A: int }", "R-2.4-3"),
        (TYPE, "{ a: b }", "R-2.4-3"),
    ]);
}

/// `fn_type`: any number of types in the parentheses, and the innermost type
/// takes the `?` after the result.
#[test]
fn a_function_type_has_a_result() {
    assert_trees(&[
        (
            TY,
            "() -> void",
            "FN_TYPE[L_PAREN R_PAREN THIN_ARROW LOWER]",
        ),
        (
            TY,
            "(int) -> A",
            "FN_TYPE[L_PAREN LOWER R_PAREN THIN_ARROW UPPER]",
        ),
        (
            TY,
            "(int, [A]?) -> () -> b.C",
            "FN_TYPE[L_PAREN LOWER COMMA TYPE[LIST_TYPE[L_BRACK UPPER R_BRACK] QUESTION] R_PAREN \
             THIN_ARROW FN_TYPE[L_PAREN R_PAREN THIN_ARROW QUAL_UPPER[LOWER DOT UPPER]]]",
        ),
        (
            TY,
            "() -> int?",
            "FN_TYPE[L_PAREN R_PAREN THIN_ARROW TYPE[LOWER QUESTION]]",
        ),
        (
            TY,
            "(() -> int)?",
            "TYPE[TYPE_ATOM[L_PAREN FN_TYPE[L_PAREN R_PAREN THIN_ARROW LOWER] R_PAREN] QUESTION]",
        ),
        (
            TY,
            "((int) -> A) -> B",
            "FN_TYPE[L_PAREN FN_TYPE[L_PAREN LOWER R_PAREN THIN_ARROW UPPER] R_PAREN \
             THIN_ARROW UPPER]",
        ),
    ]);
    assert_rules(&[
        (TYPE, "()", "G-program"),
        (TYPE, "() ->", "G-program"),
        (TYPE, "(int, str)", "G-program"),
        (TYPE, "(int,)", "G-program"),
        (TYPE, "(int,) -> int", "G-program"),
        (TYPE, "(,) -> int", "G-program"),
        (TYPE, "(int str) -> int", "G-program"),
        (TYPE, "() => int", "G-program"),
        (TYPE, "() int", "G-program"),
        (TYPE, "int -> int", "G-program"),
        (TYPE, "(a: int) -> int", "R-2.4-3"),
        (TYPE, "(myType) -> int", "R-2.4-2"),
        (TYPE, "() -> myType", "R-2.4-2"),
    ]);
}

/// `type_proj` and `tproj` (§3.9(1g)): `.{` after a type, entries between
/// `isep`, one at least.
#[test]
fn a_projection_follows_a_type() {
    assert_trees(&[
        (
            TY,
            "User.{ a }",
            "NAMED_TYPE[UPPER TYPE_PROJ[DOT_L_BRACE LOWER R_BRACE]]",
        ),
        (
            TY,
            "a.B.{ c, d?, match\n ...E }?",
            "TYPE[NAMED_TYPE[QUAL_UPPER[LOWER DOT UPPER] TYPE_PROJ[DOT_L_BRACE LOWER COMMA \
             TPROJ[LOWER QUESTION] COMMA MATCH_KW NEWLINE TPROJ[DOT_DOT_DOT UPPER] R_BRACE]] QUESTION]",
        ),
        (
            TY,
            "A.{ b.{ c }, d? .{ e, }, }",
            "NAMED_TYPE[UPPER TYPE_PROJ[DOT_L_BRACE \
             TPROJ[LOWER TYPE_PROJ[DOT_L_BRACE LOWER R_BRACE]] COMMA \
             TPROJ[LOWER QUESTION TYPE_PROJ[DOT_L_BRACE LOWER COMMA R_BRACE]] COMMA R_BRACE]]",
        ),
        (
            TY,
            "A\n  .{ b }",
            "NAMED_TYPE[UPPER TYPE_PROJ[DOT_L_BRACE LOWER R_BRACE]]",
        ),
        // The arguments, the refinement and the projection, in this order.
        (
            TY,
            "map<A, B>(1..).{ c }",
            "NAMED_TYPE[LOWER TYPE_ARGS[LT UPPER COMMA UPPER GT] \
             REFINEMENT[L_PAREN RANGE_SPEC[INT DOT_DOT] R_PAREN] \
             TYPE_PROJ[DOT_L_BRACE LOWER R_BRACE]]",
        ),
    ]);
    assert_rules(&[
        (TYPE, "A.{}", "G-program"),
        (TYPE, "A.{ , }", "G-program"),
        (TYPE, "A.{ b c }", "G-program"),
        (TYPE, "A.{ b; c }", "G-program"),
        (TYPE, "A.{ b: int }", "G-program"),
        (TYPE, "A.{ b", "G-program"),
        (TYPE, "A.{ ... }", "G-program"),
        (TYPE, "A.{ b.c }", "G-program"),
        (TYPE, "A.{ b }.{ c }", "G-program"),
        (TYPE, "A.{ b }<C>", "G-program"),
        (TYPE, "A(1..2)<B>", "G-program"),
        (TYPE, "A?.{ b }", "G-program"),
        (TYPE, "A.{ B }", "R-2.4-3"),
        (TYPE, "A.{ ...b }", "R-2.4-3"),
        (TYPE, "A.{ _ }", "R-2.4-1"),
        (TYPE, "A.{ myField, b }", "R-2.4-2"),
        (TYPE, "myType.{ a }", "R-2.4-2"),
        // §2.8(2): `.{` is one token.
        (TYPE, "A. { b }", "R-2.8-2"),
        (TYPE, "A.{ b. { c } }", "R-2.8-2"),
        (TYPE, "a.B. { c }?", "R-2.8-2"),
        (TYPE, "A.\n{ b }", "R-2.8-2"),
    ]);
    one_report(FILE, "let a: str. { b } = 1", "R-2.8-2", ".");
}

/// §3.9(1a), (1g), (6): what follows a type is not read as a part of it.
#[test]
fn a_type_ends_before_what_follows_it() {
    let before = |rest: &'static str| -> (String, String) {
        (format!("type A = int{rest}"), rest.trim().to_owned())
    };
    for rest in [
        " =", " in", " {", " as", " b", " 1", " \"a\"", " )", " ]", " :",
    ] {
        let (text, at) = before(rest);
        one_report(FILE, &text, "G-program", &at);
    }
}

/// `type_name` and `qual_upper`, as other parts of the grammar call them:
/// the name alone, and what follows it is left.
#[test]
fn a_name_is_read_without_what_follows() {
    const NAME: Rule = |p| types::type_name(p);
    const QUAL: Rule = |p| types::qual_upper(p);
    // What is left becomes an `ERROR` node, for `parse_as` reads one name.
    let left = |f: Rule, text: &str| {
        let parse = crate::common::check::parse_as(text, f);
        crate::common::shape_of(&parse.syntax())
    };
    assert_trees(&[
        (NAME, "User", "UPPER"),
        (NAME, "int", "LOWER"),
        (NAME, "int.User", "QUAL_UPPER[LOWER DOT UPPER]"),
        (QUAL, "User", "UPPER"),
        (QUAL, "a.b.User", "QUAL_UPPER[LOWER DOT LOWER DOT UPPER]"),
    ]);
    assert_eq!(left(NAME, "User?"), "PROGRAM[UPPER ERROR[QUESTION] EOF]");
    assert_eq!(
        left(NAME, "User<A>"),
        "PROGRAM[UPPER ERROR[LT UPPER GT] EOF]"
    );
    assert_eq!(
        left(NAME, "id.{a}"),
        "PROGRAM[LOWER ERROR[DOT_L_BRACE LOWER R_BRACE] EOF]"
    );
    assert_eq!(
        left(NAME, "id. {a}"),
        "PROGRAM[LOWER ERROR[DOT L_BRACE LOWER R_BRACE] EOF]"
    );
    assert_eq!(
        left(QUAL, "a.User(b)"),
        "PROGRAM[QUAL_UPPER[LOWER DOT UPPER] ERROR[L_PAREN LOWER R_PAREN] EOF]"
    );
    // A built-in type's word alone is no `qual_upper`.
    let int = crate::common::check::parse_as("int", QUAL);
    assert_eq!(rules(&int), ["R-2.4-3"].into());
}
