//! Texts that each part of the grammar must judge alike, by the task that runs
//! them: one mistake each with the one rule it breaks, for
//! [`super::check::assert_rules`], and the forms that nest, for
//! [`super::check::assert_depth`].
//!
//! `JOINT_*` need the grammar of more than one task; `tests/seams` runs those.

// The closures in `Read` hold for a text of any lifetime; the bare functions
// do not.
#![allow(clippy::redundant_closure)]

use super::check::{Nest, Read, Rule, assert_trees, parse_as, parse_file};
use ryo_syntax::parse::{expr, markup, stmt, types};

const FILE: Read = parse_file;
const TYPE: Read = |t| parse_as(t, |p| types::ty(p));
const EXPR: Read = |t| parse_as(t, |p| expr::expr(p));
const BLOCK: Read = |t| parse_as(t, |p| stmt::block(p));
const COMPONENT: Read = |t| parse_as(t, |p| stmt::component_body(p));
const FOR: Read = |t| parse_as(t, |p| stmt::for_stmt(p));
const MARKUP: Read = |t| parse_as(t, |p| markup::markup(p));

/// Run by `tests/parse_decl` (T-FE-03).
pub const DECL_MISTAKES: &[(Read, &str, &str)] = &[
    // Names, labels and words.
    (FILE, "type point { x: int }", "R-2.4-3"),
    (FILE, "let a: strin = 1", "R-2.4-3"),
    (FILE, "fn f(Name: int) {}", "R-2.4-3"),
    (FILE, "type A { Name: int }", "R-2.4-3"),
    (FILE, "table T { Name: str }", "R-2.4-3"),
    (FILE, "type A = B.{ Name }", "R-2.4-3"),
    (FILE, "fn _() {}", "R-2.4-1"),
    (FILE, "type A { _: int }", "R-2.4-1"),
    (FILE, "use a.{ _ }", "R-2.4-1"),
    (FILE, "fn f(if: int) {}", "R-2.5-1"),
    (FILE, "use a.{ if }", "R-2.5-1"),
    (FILE, "let a: if = 1", "R-2.5-1"),
    // After a `.` a reserved word breaks the grammar alone.
    (FILE, "use a.if", "G-program"),
    (FILE, "get \"/a\" => a.if", "G-program"),
    // The lexer has rejected the first token of the type.
    (FILE, "let a: myType<int> = 1", "R-2.4-2"),
    (FILE, "let a: myType(1..5) = 1", "R-2.4-2"),
    (FILE, "let a: myShop.Item? = 1", "R-2.4-2"),
    (FILE, "fn f(a: [myType]) -> myType {}", "R-2.4-2"),
    // Literals that are not closed.
    (FILE, "let a: str(re\"a) = 1", "R-2.7-T2-3"),
    (FILE, "get \"/a => b\nlet c = 1", "R-2.7-P6"),
    // `cached`, `pub` and `private`.
    (FILE, "pub cached fn f() {}", "R-2.5-P2"),
    (FILE, "group \"/a\" { cached get \"/b\" => c }", "R-2.5-P2"),
    (FILE, "client a { fn f() = cached get \"/b\" }", "G-program"),
    (FILE, "pub get \"/a\" => b", "R-3.3-1"),
    (FILE, "group \"/a\" { pub get \"/b\" => c }", "R-3.3-1"),
    (FILE, "pub\nlet a = 1", "G-program"),
    (FILE, "pub hello", "G-program"),
    // Strings that take no hole or touch a word.
    (FILE, "test \"a{b}\" { c }", "R-3.3-5"),
    (FILE, "table T as \"a{b}\" { c: int }", "R-3.3-5"),
    (
        FILE,
        "type A { a: int, require b else \"c{d}\" }",
        "R-3.3-5",
    ),
    (FILE, "type A { a: int, require b else\"c\" }", "R-2.7-P4"),
    (FILE, "test'a' { b }", "R-2.7-P4"),
    (FILE, "test\"a\" { b }", "R-2.7-P4"),
    (FILE, "get'/a' => b", "R-2.7-P4"),
    // The other static rules.
    (FILE, "ws \"/a\" => b", "R-3.3-4"),
    (FILE, "let a: B. { c } = d", "R-2.8-2"),
    (FILE, "let a: json. { c } = d", "R-2.8-2"),
    // What the grammar does not derive.
    (FILE, "use a.{\n  B,\n  c\n}", "G-program"),
    (
        FILE,
        "get \"/a\"(a: int in b catch c => d) { a }",
        "G-program",
    ),
    (FILE, "get => a", "G-program"),
    (FILE, "job a() with 1 { b }", "G-program"),
    (FILE, "fn f(a: , b: int) {}", "G-program"),
    (FILE, "fn f(a int) {}", "G-program"),
    (FILE, "type A { a: int b: str }", "G-program"),
    (FILE, "let a: [int = 1", "G-program"),
    (FILE, "client a { fn b() = \"/\" }", "G-program"),
    (FILE, "table T { policy delete = a }", "G-program"),
    // Lists that need an element, or take no separator after the last.
    (FILE, "enum A {}", "G-program"),
    (FILE, "enum A { b() }", "G-program"),
    (FILE, "type A = B.{}", "G-program"),
    (FILE, "type A = (int,) -> int", "G-program"),
    (FILE, "type A = map<str, int,>", "G-program"),
    (FILE, "type A<T,> { a: T }", "G-program"),
    (FILE, "table T { a: int, index(a,) }", "G-program"),
];

/// Words that are names where they stand, each a file and its tree, for
/// [`super::check::assert_files`]. Run by `tests/parse_decl` (T-FE-03).
pub const DECL_WORDS: &[(&str, &str)] = &[
    (
        "type A { require: int, require?: str }",
        "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE FIELD[REQUIRE_KW COLON LOWER] COMMA \
         FIELD[REQUIRE_KW QUESTION COLON LOWER] R_BRACE]]]",
    ),
    (
        "table T { require: int unique, index: str, index(index) }",
        "ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE COLUMN[REQUIRE_KW COLON LOWER UNIQUE_KW] COMMA \
         COLUMN[LOWER COLON LOWER] COMMA INDEX_DECL[INDEX_KW L_PAREN LOWER R_PAREN] R_BRACE]]",
    ),
    (
        "let a: id.User = b",
        "ITEM[LET_DECL[LET_KW LOWER COLON QUAL_UPPER[LOWER DOT UPPER] EQ LOWER]]",
    ),
];

/// Run by `tests/parse_decl` (T-FE-03).
pub const DECL_NESTS: &[Nest] = &[
    nest(TYPE, "", "stream<", "int", ">"),
    nest(TYPE, "", "map<str, ", "int", ">"),
    nest(TYPE, "", "[", "int", "]"),
    nest(TYPE, "", "(", "int", ")"),
    nest(TYPE, "", "() -> ", "int", ""),
    nest(TYPE, "", "{ a: ", "int", " }"),
    nest(TYPE, "A", ".{ a", ".{ a }", " }"),
    nest(FILE, "", "group \"/a\" { ", "get \"/\" => b", " }"),
];

/// Run by `tests/parse_expr` (T-FE-04).
pub const EXPR_MISTAKES: &[(Read, &str, &str)] = &[
    // Names, labels and words.
    (BLOCK, "{ let if = 1 }", "R-2.5-1"),
    (BLOCK, "{ let { a: if } = b }", "R-2.5-1"),
    (BLOCK, "{ let { Name } = a }", "R-2.4-3"),
    (EXPR, "{ a: 1, Name: 1 }", "R-2.4-3"),
    (EXPR, "{ a: 1, if }", "R-2.5-1"),
    (EXPR, "f(Name: 1)", "R-2.4-3"),
    (EXPR, "a.{ Name }", "R-2.4-3"),
    (EXPR, "a is .b(Name: c)", "R-2.4-3"),
    (EXPR, "a._", "R-2.4-1"),
    (COMPONENT, "{ state a = 1 }", "R-2.5-P2"),
    (EXPR, "(User, b) => 1", "R-2.4-3"),
    (EXPR, "(if, b) => 1", "R-2.5-1"),
    (EXPR, "User => 1", "G-program"),
    (EXPR, "f { User => 1 }", "G-program"),
    (BLOCK, "{ let [User] = a }", "R-2.4-3"),
    // After a `.` a reserved word breaks the grammar alone.
    (EXPR, ".if", "G-program"),
    (EXPR, "a is .if", "G-program"),
    (EXPR, "a is shop.if", "G-program"),
    // The lexer has rejected the name that begins an operand, a place or a
    // pattern.
    (EXPR, "getUser()", "R-2.4-2"),
    (EXPR, "userName(a, b)", "R-2.4-2"),
    (EXPR, "userName - 1", "R-2.4-2"),
    (EXPR, "a + myVar.b < c", "R-2.4-2"),
    (EXPR, "(userName, b) => c", "R-2.4-2"),
    (EXPR, "userName => b", "R-2.4-2"),
    (EXPR, "a is myCase(b)", "R-2.4-2"),
    (EXPR, "match a { myCase => 1, b => 2 }", "R-2.4-2"),
    (BLOCK, "{ userName.a = 1 }", "R-2.4-2"),
    (BLOCK, "{ userNames[0] = 1 }", "R-2.4-2"),
    (BLOCK, "{ a.myVar[b].c = 1 }", "R-2.4-2"),
    (EXPR, "[myVar: a, b: c]", "R-2.4-2"),
    (BLOCK, "{ return getUser(a) }", "R-2.4-2"),
    // Literals that are not closed.
    (BLOCK, "{ \"abc }", "R-2.7-P1"),
    (BLOCK, "{ f('abc) }", "R-2.7-P2"),
    // Strings that take no hole or touch a word.
    (EXPR, "a is \"b{c}\"", "R-3.8-P1"),
    (BLOCK, "{ return\"a\" }", "R-2.7-P4"),
    (BLOCK, "{ return'a' }", "R-2.7-P4"),
    (BLOCK, "{ return\"a{b}\" }", "R-2.7-P4"),
    (BLOCK, "{ throw\"a\" }", "R-2.7-P4"),
    (BLOCK, "{ require a else\"b\" }", "R-2.7-P4"),
    (EXPR, "a ?? throw\"b\"", "R-2.7-P4"),
    (EXPR, "a in\"b\"", "R-2.7-P4"),
    (EXPR, "a is\"b\"", "R-2.7-P4"),
    (EXPR, "a is'b'", "R-2.7-P4"),
    (EXPR, "match\"a\" { _ => 1 }", "R-2.7-P4"),
    (EXPR, "f'a'", "R-2.7-P4"),
    // Operators.
    (EXPR, "a < b < c", "R-3.10-T1-6"),
    (EXPR, "1..2..3", "R-3.10-T1-7"),
    (EXPR, "a + < b", "R-2.10-P1"),
    (EXPR, "a < b <", "G-program"),
    (EXPR, "f(a + * b < c < d)", "G-program"),
    (EXPR, "a. { b }", "R-2.8-2"),
    (EXPR, "a? .b", "R-2.8-2"),
    // Braces, and heads (§3.9(1), (3)).
    (EXPR, "User { a: 1 }", "R-3.9-1e"),
    (EXPR, "if a catch { b }", "G-program"),
    (EXPR, "if a is { b } { c }", "G-program"),
    (EXPR, "if { a: 1 } { b }", "G-program"),
    // What the grammar does not derive.
    (BLOCK, "{ let {\n  a,\n  b\n} = c }", "G-program"),
    (EXPR, "a is {\n  b,\n  c\n}", "G-program"),
    (BLOCK, "{ let a: = 1 }", "G-program"),
    (BLOCK, "{ a b }", "G-program"),
    (EXPR, "a +", "G-program"),
    (EXPR, "f(a b)", "G-program"),
    (EXPR, "f(a, , b)", "G-program"),
    (EXPR, "f(a: T b)", "G-program"),
    (BLOCK, "{ a[b c] = 1 }", "G-program"),
    (BLOCK, "{ a[b\n c].d += 1 }", "G-program"),
    // Lists that need an element, or whose elements are of one form.
    (EXPR, "a.{}", "G-program"),
    (EXPR, "match a {}", "G-program"),
    (EXPR, "a catch {}", "G-program"),
    (EXPR, "[a: b, c]", "G-program"),
    (EXPR, "[a, b: c]", "G-program"),
    (EXPR, "[: b, c: d]", "G-program"),
    (BLOCK, "{ let [] = a }", "G-program"),
    (BLOCK, "{ let [a,] = b }", "G-program"),
    (BLOCK, "{ let [...a] = b }", "G-program"),
    (BLOCK, "{ var { a } = b }", "G-program"),
];

/// Run by `tests/parse_expr` (T-FE-04).
pub const EXPR_NESTS: &[Nest] = &[
    nest(EXPR, "", "(", "a", ")"),
    nest(EXPR, "", "f(", "a", ")"),
    nest(EXPR, "", "a[", "b", "]"),
    nest(EXPR, "", "[", "a", "]"),
    nest(EXPR, "", "[a: ", "b", "]"),
    nest(EXPR, "", "{ a: ", "b", " }"),
    nest(EXPR, "", "a => ", "b", ""),
    nest(EXPR, "", "{ a; ", "b", " }"),
    nest(EXPR, "", "f { ", "a", " }"),
    nest(EXPR, "", "if a { ", "b", " }"),
    nest(EXPR, "", "match a { _ => ", "b", " }"),
    nest(EXPR, "", "a catch { _ => ", "b", " }"),
    nest(EXPR, "", "a catch b => ", "c", ""),
    nest(EXPR, "", "\"{", "a", "}\""),
    nest(EXPR, "a", ".{ a", ".{ a }", " }"),
    nest(EXPR, "a is ", ".b(c: ", "d", ")"),
    nest(EXPR, "a is ", "[", "b", "]"),
    nest(EXPR, "a is ", "{ b: ", "c", " }"),
    nest(FOR, "", "for a in b { ", "c", " }"),
    nest(BLOCK, "", "{ while a ", "{ b }", " }"),
    nest(BLOCK, "", "{ parallel ", "{ a }", " }"),
];

/// Where a `<` is an operator and where it begins markup (§3.9(6)), for
/// [`super::check::assert_trees`]. Run by `tests/parse_expr` (T-FE-04).
pub const LESS_OR_MARKUP: &[(Rule, &str, &str)] = &[
    (|p| expr::expr(p), "a < b", "COMPARE[LOWER LT LOWER]"),
    (|p| expr::expr(p), "a<b", "COMPARE[LOWER LT LOWER]"),
    (|p| expr::expr(p), "a <b", "COMPARE[LOWER LT LOWER]"),
    (
        |p| expr::expr(p),
        "f(a <b, c> d)",
        "POSTFIX[LOWER CALL_ARGS[L_PAREN COMPARE[LOWER LT LOWER] COMMA \
         COMPARE[LOWER GT LOWER] R_PAREN]]",
    ),
    (
        |p| expr::expr(p),
        "a == <b>it's</b> && c <b || d > <i/>",
        "OR_EXPR[AND_EXPR[COMPARE[LOWER EQ_EQ ELEMENT[TAG_START HTML_NAME TAG_END TEXT \
         END_TAG_START HTML_NAME TAG_END]] AMP_AMP COMPARE[LOWER LT LOWER]] PIPE_PIPE \
         COMPARE[LOWER GT ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE]]]",
    ),
];

/// Checks each binary operator with markup on its right and on its left. Run
/// with [`LESS_OR_MARKUP`].
pub fn assert_markup_beside_operators() {
    const ELEMENT: &str =
        "ELEMENT[TAG_START HTML_NAME TAG_END TEXT END_TAG_START HTML_NAME TAG_END]";
    for (op, token, node) in [
        ("??", "QUESTION_QUESTION", "COALESCE"),
        ("||", "PIPE_PIPE", "OR_EXPR"),
        ("&&", "AMP_AMP", "AND_EXPR"),
        ("==", "EQ_EQ", "COMPARE"),
        ("!=", "BANG_EQ", "COMPARE"),
        ("<", "LT", "COMPARE"),
        ("<=", "LT_EQ", "COMPARE"),
        (">", "GT", "COMPARE"),
        (">=", "GT_EQ", "COMPARE"),
        ("in", "IN_KW", "COMPARE"),
        ("..", "DOT_DOT", "RANGE"),
        ("..<", "DOT_DOT_LT", "RANGE"),
        ("+", "PLUS", "ADDITIVE"),
        ("-", "MINUS", "ADDITIVE"),
        ("*", "STAR", "TERM"),
        ("/", "SLASH", "TERM"),
        ("%", "PERCENT", "TERM"),
    ] {
        let expr: Rule = |p| expr::expr(p);
        let right = (
            format!("a {op} <b>it's</b>"),
            format!("{node}[LOWER {token} {ELEMENT}]"),
        );
        let left = (
            format!("<b>it's</b> {op} a"),
            format!("{node}[{ELEMENT} {token} LOWER]"),
        );
        assert_trees(&[(expr, &right.0, &right.1), (expr, &left.0, &left.1)]);
    }
}

/// Run by `tests/parse_markup` (T-FE-05).
pub const MARKUP_MISTAKES: &[(Read, &str, &str)] = &[
    // End tags.
    (MARKUP, "<p></b>", "R-3.7-2"),
    (MARKUP, "<p>{a}</b>", "R-3.7-2"),
    (MARKUP, "<div><p>a</b>it's</div>", "R-3.7-2"),
    (MARKUP, "<div><p>a</div>", "R-3.7-2"),
    (MARKUP, "<p>a", "R-3.7-1"),
    (MARKUP, "<p>a<br></br>b</p>", "R-2.10-P8"),
    (
        MARKUP,
        "<div>\n  <input></input>\n  <p>it's</p>\n</div>",
        "R-2.10-P8",
    ),
    (MARKUP, "<></br>it's</>", "R-2.10-P8"),
    (MARKUP, "<p>a</>", "G-program"),
    (MARKUP, "<>a</p>", "G-program"),
    (MARKUP, "<p>a</ >", "G-program"),
    (MARKUP, "<>a", "G-program"),
    // An end tag before this one was forgotten: the lexer is one element
    // behind, so nothing after it is judged.
    (MARKUP, "<ul><li>a</ul> 1 < 2, {it's} \"", "R-3.7-2"),
    (MARKUP, "<div><ul><li>a</ul><p>b</p></div>", "R-3.7-2"),
    (MARKUP, "<a.B><p>a</a.B>", "R-3.7-2"),
    (MARKUP, "<div><>a</div>", "G-program"),
    (MARKUP, "<b><p><b>x</b>a</></b>", "G-program"),
    (MARKUP, "<p>a<!-- b</p>", "R-2.10-T1-3"),
    // Names, attributes and holes.
    (MARKUP, "<ui.card />", "R-2.10-1"),
    (MARKUP, "<p c=></p>", "G-program"),
    (MARKUP, "<p =\"a\"></p>", "G-program"),
    (MARKUP, "<p 1a=\"b\">c</p>", "R-2.2-T1-3"),
    (MARKUP, "<p>{}</p>", "G-program"),
    (MARKUP, "<p>{a b}</p>", "G-program"),
    // Holes that are not closed: the end tag is read as code.
    (MARKUP, "<p>{</p>", "R-2.10-P1"),
    (MARKUP, "<p>{a</p>", "G-program"),
    (MARKUP, "<p b={a>c</p>", "G-program"),
    (MARKUP, "<body><main>{a</main></body>", "G-program"),
    (MARKUP, "<ul><li>{a</li><li>b</li></ul>", "G-program"),
];

/// Run by `tests/parse_markup` (T-FE-05).
pub const MARKUP_NESTS: &[Nest] = &[
    nest(MARKUP, "", "<b>", "a", "</b>"),
    nest(MARKUP, "", "<a.B c>", "a", "</a.B>"),
    nest(MARKUP, "", "<>", "a", "</>"),
];

/// Texts that need the grammar of more than one task.
pub const JOINT_MISTAKES: &[(Read, &str, &str)] = &[
    (FILE, "fn F() {\n  state a = 1\n  <p>b</p>\n}\n", "R-2.5-P2"),
    (FILE, "get \"/a\"(a: str in\"b\") => c\n", "R-2.7-P4"),
    (
        FILE,
        "fn F() {\n  <div>\n    <br></br>\n    <p>it's</p>\n  </div>\n}\nfn f() {}\n",
        "R-2.10-P8",
    ),
    (FILE, "fn F() {\n  <ul>\n    <li>a</ul>\n}\n", "R-3.7-2"),
    (FILE, "fn F() {\n  <ul>\n    <li>a</ ul>\n}\n", "R-3.7-2"),
    (
        FILE,
        "fn F() {\n  let n = theName\n  <p>{n}, it's</p>\n}\n",
        "R-2.4-2",
    ),
    (
        FILE,
        "fn F() { <ul>{for a in b { <li>x }}</ul> }\nfn f() { \"it's\" }\n",
        "R-3.7-2",
    ),
    (
        FILE,
        "fn F() { <ul>{for a in b { <li><i>x</li> }}</ul> }\n",
        "R-3.7-2",
    ),
    (FILE, "fn F() { <p>{f(<b>x)}</p> }\n", "R-3.7-2"),
    (
        FILE,
        "fn F() { <p>{if a { <b>x</i> }}</p> }\nlet a = 1\n",
        "R-3.7-2",
    ),
    (FILE, "fn F() { <p>a</> }\nlet a = 1\n", "G-program"),
    (FILE, "fn F() { <>a</p> }\nlet a = 1\n", "G-program"),
    (FILE, "fn F() { <p>{a, b}</p> }\nlet a = 1\n", "G-program"),
    (FILE, "fn F() { <p>a</b> }\nlet a = 1\n", "R-3.7-2"),
    (
        FILE,
        "fn f() { if a catch { b } }\nlet a = 1\n",
        "G-program",
    ),
    (FILE, "fn f() { g(x => { a; b, d }, c) }\n", "G-program"),
    (FILE, "fn f() { g(a, b }\nlet y = 2\n", "G-program"),
    (FILE, "let a =\nlet b = 1\n", "G-program"),
    (FILE, "let a = b + myVar * 2\nlet y = 1\n", "R-2.4-2"),
    (FILE, "a + b\nlet y = 1\n", "G-program"),
    (FILE, "fn f() { \"abc }\n", "R-2.7-P1"),
    (FILE, "fn f() { g('abc) }\n", "R-2.7-P2"),
    (FILE, "let a = getUser(b)\nlet c = 1\n", "R-2.4-2"),
];

/// Files that need the right function at a call from one part to another: with
/// the one named beside each text in its place, the text is refused.
pub const JOINT_FILES: &[(&str, &str)] = &[
    // The value of an attribute and the content of a hole are any expression,
    // a lambda and a `catch` included; `coalesce` reads neither.
    (
        "fn F() { <a @click={() => b}/> }",
        "ITEM[FN_DECL[FN_KW UPPER L_PAREN R_PAREN BLOCK[L_BRACE ELEMENT[TAG_START HTML_NAME \
         ATTRIBUTE[ATTR_NAME EQ HOLE[L_BRACE LAMBDA[LAMBDA_HEAD[L_PAREN R_PAREN] FAT_ARROW LOWER] \
         R_BRACE]] TAG_SELF_CLOSE] R_BRACE]]]",
    ),
    (
        "fn F() { <p>{a catch b => c}</p> }",
        "ITEM[FN_DECL[FN_KW UPPER L_PAREN R_PAREN BLOCK[L_BRACE ELEMENT[TAG_START HTML_NAME TAG_END \
         HOLE[L_BRACE CATCH_EXPR[LOWER CATCH_KW HANDLER[LOWER FAT_ARROW LOWER]] R_BRACE] \
         END_TAG_START HTML_NAME TAG_END] R_BRACE]]]",
    ),
    // So are the value of a `let`, a default and the argument of a
    // refinement, and the condition of an invariant and of a policy.
    (
        "let a = b catch c => d",
        "ITEM[LET_DECL[LET_KW LOWER EQ CATCH_EXPR[LOWER CATCH_KW HANDLER[LOWER FAT_ARROW LOWER]]]]",
    ),
    (
        "type A { a: int = b catch c => d, require a catch b => c else \"d\" }",
        "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE FIELD[LOWER COLON LOWER EQ \
         CATCH_EXPR[LOWER CATCH_KW HANDLER[LOWER FAT_ARROW LOWER]]] COMMA \
         INVARIANT[REQUIRE_KW CATCH_EXPR[LOWER CATCH_KW HANDLER[LOWER FAT_ARROW LOWER]] \
         ELSE_KW STRING] R_BRACE]]]",
    ),
    (
        "type A = int(min: a catch b => c)",
        "ITEM[TYPE_DECL[TYPE_KW UPPER EQ NAMED_TYPE[LOWER REFINEMENT[L_PAREN REFINE_ARG[LOWER COLON \
         CATCH_EXPR[LOWER CATCH_KW HANDLER[LOWER FAT_ARROW LOWER]]] R_PAREN]]]]",
    ),
    (
        "table A { a: int key, policy read = b catch c => d }",
        "ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE COLUMN[LOWER COLON LOWER KEY_KW] COMMA \
         POLICY_DECL[POLICY_KW LOWER EQ CATCH_EXPR[LOWER CATCH_KW HANDLER[LOWER FAT_ARROW LOWER]]] \
         R_BRACE]]",
    ),
    // `state` is a name in every body but a component's, whose own function
    // `component_body` is.
    (
        "test \"a\" { state = 1 }",
        "ITEM[TEST_DECL[TEST_KW STRING BLOCK[L_BRACE ASSIGN_STMT[LOWER EQ INT] R_BRACE]]]",
    ),
    (
        "fn f() { let a = { state = 1 } }",
        "ITEM[FN_DECL[FN_KW LOWER L_PAREN R_PAREN BLOCK[L_BRACE LET_STMT[LET_KW LOWER EQ \
         BLOCK[L_BRACE ASSIGN_STMT[LOWER EQ INT] R_BRACE]] R_BRACE]]]",
    ),
];

/// Where an `ERROR` node stands in the tree of a mistake that a rule names,
/// each as the whole tree of the text.
pub const JOINT_SHAPES: &[(Read, &str, &str)] = &[
    (
        FILE,
        "test \"a{b}\" { c }",
        "PROGRAM[ITEM[TEST_DECL[TEST_KW ERROR[TEMPLATE[STRING_START STRING_PART \
         TEMPLATE_HOLE[L_BRACE LOWER R_BRACE] STRING_END]] BLOCK[L_BRACE LOWER R_BRACE]]] EOF]",
    ),
    (
        EXPR,
        "a is \"b{c}\"",
        "PROGRAM[COMPARE[LOWER IS_KW PATTERN[ERROR[TEMPLATE[STRING_START STRING_PART \
         TEMPLATE_HOLE[L_BRACE LOWER R_BRACE] STRING_END]]]] EOF]",
    ),
    (
        MARKUP,
        "<p>a<br></br>b</p>",
        "PROGRAM[ELEMENT[TAG_START HTML_NAME TAG_END TEXT \
         ELEMENT[TAG_START HTML_NAME TAG_END] ERROR[END_TAG_START HTML_NAME TAG_END] TEXT \
         END_TAG_START HTML_NAME TAG_END] EOF]",
    ),
    // The rejected name is the value of the hole, so no loop begins after it.
    (
        MARKUP,
        "<p>{myVar for a in b {}}</p>",
        "PROGRAM[ELEMENT[TAG_START HTML_NAME TAG_END HOLE[L_BRACE ERROR_TOKEN \
         ERROR[FOR_KW LOWER IN_KW LOWER L_BRACE R_BRACE] R_BRACE] \
         END_TAG_START HTML_NAME TAG_END] EOF]",
    ),
];

/// Texts that need the grammar of more than one task.
pub const JOINT_NESTS: &[Nest] = &[
    nest(EXPR, "", "<b>{", "a", "}</b>"),
    nest(EXPR, "", "f(x => { ", "a", " })").of(3),
    nest(EXPR, "", "<b>{if a { ", "b", " }}</b>").of(2),
    nest(EXPR, "", "<b>{for a in b { ", "c", " }}</b>").of(2),
];

const fn nest(
    read: Read,
    before: &'static str,
    open: &'static str,
    inside: &'static str,
    close: &'static str,
) -> Nest {
    Nest {
        read,
        levels: 1,
        before,
        open,
        inside,
        close,
    }
}

impl Nest {
    /// The same form, whose `open` adds `levels`.
    const fn of(self, levels: usize) -> Nest {
        Nest { levels, ..self }
    }
}
