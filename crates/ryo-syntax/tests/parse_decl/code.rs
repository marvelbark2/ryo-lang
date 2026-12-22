//! The declarations of code (§3.3): `use`, `let`, `fn` and `test`, and the
//! parameters that they share with others.

use crate::common::check::{assert_files, assert_rules, parse_file, rules};
use crate::support::{FILE, one_report, wrong_tree};

/// `use_decl`, `module_path`, `use_name`.
#[test]
fn a_use_has_a_path_and_names() {
    assert_files(&[
        ("use a", "ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER]]]"),
        (
            "use a.b.c",
            "ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER DOT LOWER DOT LOWER]]]",
        ),
        (
            "use a.{B}",
            "ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER] DOT_L_BRACE UPPER R_BRACE]]",
        ),
        (
            "use a.b.{ c, D, e, }",
            "ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER DOT LOWER] DOT_L_BRACE \
             LOWER COMMA UPPER COMMA LOWER COMMA R_BRACE]]",
        ),
        // A line ends nothing after `.{` and `,` (§2.9(2)).
        (
            "use a.{\n  B,\n  c,\n}\n",
            "ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER] DOT_L_BRACE \
             UPPER COMMA LOWER COMMA R_BRACE]] NEWLINE",
        ),
        // Nor before `.` and `.{` (§2.9(3)).
        (
            "use a\n  .b\n  .{C}",
            "ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER DOT LOWER] DOT_L_BRACE UPPER R_BRACE]]",
        ),
    ]);
}

/// `use_decl`: what it does not derive.
#[test]
fn a_use_that_is_wrong() {
    assert_rules(&[
        (FILE, "use", "G-program"),
        (FILE, "use \"a\"", "G-program"),
        (FILE, "use a.", "G-program"),
        (FILE, "use a..b", "G-program"),
        (FILE, "use a.{}", "G-program"),
        (FILE, "use a.{,}", "G-program"),
        (FILE, "use a.{B C}", "G-program"),
        (FILE, "use a.{B; C}", "G-program"),
        (FILE, "use a.{B.c}", "G-program"),
        (FILE, "use a.{B", "G-program"),
        (FILE, "use a.{B}.c", "G-program"),
        (FILE, "use a.{B} as c", "G-program"),
        (FILE, "use A", "R-2.4-3"),
        (FILE, "use a.B", "R-2.4-3"),
        (FILE, "use if", "R-2.5-1"),
        (FILE, "use _", "R-2.4-1"),
        (FILE, "use myModule.{A}", "R-2.4-2"),
        (FILE, "use a.myModule", "R-2.4-2"),
        (FILE, "use a.{myName, B}", "R-2.4-2"),
        (FILE, "use a. {B}", "R-2.8-2"),
        (FILE, "use a.\n{B}", "R-2.8-2"),
    ]);
    // A wrong name stands in the place of the right one.
    wrong_tree(
        "use a.B.{c, _}",
        "ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER DOT ERROR[UPPER]] DOT_L_BRACE \
         LOWER COMMA ERROR[UNDERSCORE] R_BRACE]]",
    );
    wrong_tree(
        "use myModule.{A}",
        "ITEM[USE_DECL[USE_KW MODULE_PATH[ERROR_TOKEN] DOT_L_BRACE UPPER R_BRACE]]",
    );
    wrong_tree(
        "use a. {B}",
        "ITEM[USE_DECL[USE_KW MODULE_PATH[LOWER] ERROR[DOT L_BRACE] UPPER R_BRACE]]",
    );
}

/// `let_decl`.
#[test]
fn a_let_has_a_name_and_a_value() {
    assert_files(&[
        ("let a = 1", "ITEM[LET_DECL[LET_KW LOWER EQ INT]]"),
        (
            "let a: int? = b",
            "ITEM[LET_DECL[LET_KW LOWER COLON TYPE[LOWER QUESTION] EQ LOWER]]",
        ),
        (
            "let a: [str] =\n  b",
            "ITEM[LET_DECL[LET_KW LOWER COLON LIST_TYPE[L_BRACK LOWER R_BRACK] EQ LOWER]]",
        ),
        // The `>` of a type and the `=` after it are two tokens (§2.8(1)).
        (
            "let a: stream<int>= b",
            "ITEM[LET_DECL[LET_KW LOWER COLON NAMED_TYPE[LOWER TYPE_ARGS[LT LOWER GT]] EQ LOWER]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "let", "G-program"),
        (FILE, "let a", "G-program"),
        (FILE, "let = 1", "G-program"),
        (FILE, "let a: = 1", "G-program"),
        (FILE, "let a int = 1", "G-program"),
        (FILE, "let a: int", "G-program"),
        (FILE, "let a: int 1", "G-program"),
        (FILE, "let a: int == 1", "G-program"),
        (FILE, "let a += 1", "G-program"),
        (FILE, "let a, b = 1", "G-program"),
        (FILE, "let { a } = b", "G-program"),
        (FILE, "let [a] = b", "G-program"),
        (FILE, "let A = 1", "R-2.4-3"),
        (FILE, "let _ = 1", "R-2.4-1"),
        (FILE, "let for = 1", "R-2.5-1"),
        (FILE, "let myName = 1", "R-2.4-2"),
        (FILE, "let myName: int = 1", "R-2.4-2"),
    ]);
}

/// `fn_decl` and `type_params`; the body may be empty.
#[test]
fn a_function_has_parameters_and_a_body() {
    assert_files(&[
        (
            "fn a() {}",
            "ITEM[FN_DECL[FN_KW LOWER L_PAREN R_PAREN BLOCK[L_BRACE R_BRACE]]]",
        ),
        (
            "fn a<T, U>(b: T) -> U? { c }",
            "ITEM[FN_DECL[FN_KW LOWER TYPE_PARAMS[LT UPPER COMMA UPPER GT] \
             L_PAREN PARAMS[PARAM[LOWER COLON UPPER]] R_PAREN THIN_ARROW TYPE[UPPER QUESTION] \
             BLOCK[L_BRACE LOWER R_BRACE]]]",
        ),
        // What follows the `->` is a type, so its `{` is that of a record.
        (
            "fn a() -> { b: int } { c }",
            "ITEM[FN_DECL[FN_KW LOWER L_PAREN R_PAREN \
             THIN_ARROW RECORD_TYPE[L_BRACE FIELD[LOWER COLON LOWER] R_BRACE] \
             BLOCK[L_BRACE LOWER R_BRACE]]]",
        ),
        // And the `{` after the type is the body (§3.9(1a)).
        (
            "fn a() -> [B] { c }",
            "ITEM[FN_DECL[FN_KW LOWER L_PAREN R_PAREN THIN_ARROW LIST_TYPE[L_BRACK UPPER R_BRACK] \
             BLOCK[L_BRACE LOWER R_BRACE]]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "fn", "G-program"),
        (FILE, "fn () {}", "G-program"),
        (FILE, "fn a {}", "G-program"),
        (FILE, "fn a()", "G-program"),
        (FILE, "fn a() -> {}", "G-program"),
        (FILE, "fn a() = b", "G-program"),
        (FILE, "fn a() => b", "G-program"),
        (FILE, "fn a() with { b: 1 } {}", "G-program"),
        (FILE, "fn a.b() {}", "G-program"),
        (FILE, "fn a<>() {}", "G-program"),
        (FILE, "fn a<T() {}", "G-program"),
        (FILE, "fn a<T U>() {}", "G-program"),
        (FILE, "fn a<T?>() {}", "G-program"),
        (FILE, "fn a<t>() {}", "R-2.4-3"),
        (FILE, "fn a<int>() {}", "R-2.4-3"),
        (FILE, "fn a<_>() {}", "R-2.4-1"),
        (FILE, "fn a<myType>() {}", "R-2.4-2"),
        (FILE, "fn if() {}", "R-2.5-1"),
        (FILE, "fn getUser() {}", "R-2.4-2"),
        (FILE, "fn getUser<T>(a: T) {}", "R-2.4-2"),
        (FILE, "fn MAX_SIZE() {}", "R-2.4-2"),
    ]);
}

/// §3.3(2): the name of a component begins with a capital letter.
#[test]
fn a_component_is_a_function_named_by_an_upper() {
    assert_files(&[
        (
            "pub fn Card(title: str) -> html {}",
            "ITEM[PUB_KW FN_DECL[FN_KW UPPER L_PAREN PARAMS[PARAM[LOWER COLON LOWER]] R_PAREN \
             THIN_ARROW LOWER BLOCK[L_BRACE R_BRACE]]]",
        ),
        (
            "fn List<T>(items: [T]) {}",
            "ITEM[FN_DECL[FN_KW UPPER TYPE_PARAMS[LT UPPER GT] \
             L_PAREN PARAMS[PARAM[LOWER COLON LIST_TYPE[L_BRACK UPPER R_BRACK]]] R_PAREN \
             BLOCK[L_BRACE R_BRACE]]]",
        ),
        // In a function `state` is a name as any other (§2.5).
        (
            "fn f() { state }",
            "ITEM[FN_DECL[FN_KW LOWER L_PAREN R_PAREN BLOCK[L_BRACE LOWER R_BRACE]]]",
        ),
    ]);
    // In a component it is kept for a later release, and that is the body's.
    let parse = parse_file("fn F() { state }");
    assert!(!parse.diagnostics.is_empty());
    assert!(rules(&parse).iter().all(|r| *r == "R-2.5-P2"));
}

/// `params` and `param`.
#[test]
fn parameters_have_types_and_defaults() {
    assert_files(&[
        (
            "error A() -> 400",
            "ITEM[ERROR_DECL[ERROR_KW UPPER L_PAREN R_PAREN THIN_ARROW INT]]",
        ),
        (
            "error A(b: int,) -> 400",
            "ITEM[ERROR_DECL[ERROR_KW UPPER L_PAREN PARAMS[PARAM[LOWER COLON LOWER] COMMA] R_PAREN \
             THIN_ARROW INT]]",
        ),
        (
            "error A(\n  b: int = 1,\n  c: B? = null\n) -> 400",
            "ITEM[ERROR_DECL[ERROR_KW UPPER L_PAREN PARAMS[PARAM[LOWER COLON LOWER EQ INT] COMMA \
             PARAM[LOWER COLON TYPE[UPPER QUESTION] EQ NULL_KW]] R_PAREN THIN_ARROW INT]]",
        ),
        // Inside `( )` a line ends nothing (§2.9(1)).
        (
            "error A(b\n:\nint\n) -> 400",
            "ITEM[ERROR_DECL[ERROR_KW UPPER L_PAREN PARAMS[PARAM[LOWER COLON LOWER]] R_PAREN \
             THIN_ARROW INT]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "fn f(,) {}", "G-program"),
        (FILE, "fn f(a) {}", "G-program"),
        (FILE, "fn f(a:) {}", "G-program"),
        (FILE, "fn f(: int) {}", "G-program"),
        (FILE, "fn f(a?: int) {}", "G-program"),
        (FILE, "fn f(a: int b: int) {}", "G-program"),
        (FILE, "fn f(a: int; b: int) {}", "G-program"),
        (FILE, "fn f(a: int,, b: int) {}", "G-program"),
        (FILE, "fn f(...a: int) {}", "G-program"),
        (FILE, "fn f(a: int =) {}", "G-program"),
        (FILE, "fn f(a = 1) {}", "G-program"),
        // Only the parameter of a route has a source.
        (FILE, "fn f(a: int in b) {}", "G-program"),
        (FILE, "fn f(_: int) {}", "R-2.4-1"),
        (FILE, "fn f(myArg: int, b: int) {}", "R-2.4-2"),
        (FILE, "fn f(a: int, myArg: int) {}", "R-2.4-2"),
    ]);
}

/// `test_decl`, and §3.3(5) for its string.
#[test]
fn a_test_has_a_string_and_a_block() {
    assert_files(&[
        (
            "test \"\" {}",
            "ITEM[TEST_DECL[TEST_KW STRING BLOCK[L_BRACE R_BRACE]]]",
        ),
        (
            "test \"a \\{b}\" { c }",
            "ITEM[TEST_DECL[TEST_KW STRING BLOCK[L_BRACE LOWER R_BRACE]]]",
        ),
    ]);
    assert_rules(&[
        (FILE, "test {}", "G-program"),
        (FILE, "test a {}", "G-program"),
        (FILE, "test 'a' {}", "G-program"),
        (FILE, "test 1 {}", "G-program"),
        (FILE, "test \"a\"", "G-program"),
        (FILE, "test \"a\" \"b\" {}", "G-program"),
        (FILE, "test \"{a}\" {}", "R-3.3-5"),
        (FILE, "test \"a\n", "R-2.7-P1"),
    ]);
    one_report(FILE, "test \"a {b} c\" {}", "R-3.3-5", "\"");
}
