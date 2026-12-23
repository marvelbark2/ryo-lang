//! The layout of each production of §3 (ruling D-78): its shortest form, one
//! that does not fit, and what the rules say of it alone. Every text goes
//! through [`check::format`](super::check::format), so the result is parsed
//! again, compared, and formatted a second time.

use super::check::format;

/// Checks that `source` is formatted as `layout`, which is formatted as it
/// is.
#[track_caller]
fn gives(source: &str, layout: &str) {
    let out = format(source);
    assert!(
        out == layout,
        "FROM\n{source}\nEXPECTED\n{layout}\nFOUND\n{out}"
    );
    assert_eq!(format(layout), layout);
}

/// Checks that each of `texts` stays as it is.
#[track_caller]
fn stay(texts: &[&str]) {
    for text in texts {
        gives(text, text);
    }
}

/// Checks a statement, or an expression, in a function that holds one more.
#[track_caller]
fn statement(source: &str, layout: &str) {
    let mut out = String::from("fn f() {\n");
    for line in layout.lines() {
        if !line.is_empty() {
            out.push_str("  ");
        }
        out.push_str(line);
        out.push('\n');
    }
    out.push_str("  x\n}\n");
    gives(&format!("fn f() {{\n{source}\nx }}"), &out);
}

/// `text` with a name of `width` letters for each `#`, and one that begins
/// with a capital for each `@`.
fn named(text: &str, width: usize) -> String {
    text.replace('#', &"n".repeat(width))
        .replace('@', &"N".repeat(width))
}

/// Checks both sides of a limit: `source` with names of `most` letters
/// ([`named`]) is formatted as `fits`, and with one letter more as `wide`.
#[track_caller]
fn up_to(most: usize, source: &str, fits: &str, wide: &str) {
    gives(&named(source, most), &named(fits, most));
    gives(&named(source, most + 1), &named(wide, most + 1));
}

/// The same for a statement, as [`statement`] checks one.
#[track_caller]
fn statement_up_to(most: usize, source: &str, fits: &str, wide: &str) {
    statement(&named(source, most), &named(fits, most));
    statement(&named(source, most + 1), &named(wide, most + 1));
}

#[test]
fn files() {
    gives("", "");
    gives(" \n\t\r\n ", "");
    gives(";\n;", "");
    gives("// a", "// a\n");
    gives("\n\n  // a  \n\n\n// b\t\n\n", "// a\n\n// b\n");
    gives("let a=1", "let a = 1\n");
    gives(
        "\n\nlet a = 1;let b = 2;;\n;let c = 3\n\n\n\nlet d = 4\n\n",
        "\
let a = 1
let b = 2
let c = 3

let d = 4
",
    );
    gives(
        "let a = 1\r\n\r\n\r\n  let b = 2 // b\r\n",
        "let a = 1\n\nlet b = 2 // b\n",
    );
}

/// A line that holds a separator is no blank one, whether that stays or goes;
/// a blank line on either side of it stays.
#[test]
fn a_separator_on_a_line_of_its_own() {
    gives("let a = 1\n;\nlet b = 2", "let a = 1\nlet b = 2\n");
    gives("let a = 1;\n;;\n;\nlet b = 2", "let a = 1\nlet b = 2\n");
    for between in ["\n\n;\n", ";\n\n", "\n;\n\n", "\n\n;\n;\n\n\n"] {
        gives(
            &format!("let a = 1{between}let b = 2"),
            "let a = 1\n\nlet b = 2\n",
        );
    }
    gives(
        "let a = 1\n;\n// b\n\n;\nlet b = 2",
        "let a = 1\n// b\n\nlet b = 2\n",
    );
    statement("a\n;\nb\n\n;\nc", "a\nb\n\nc");
    statement("a.in\n;\nb", "a.in;\nb");
    // A line end before a `,` counts for nothing only where the line before it
    // is not finished (§2.9(2)).
    statement(
        "a = {\nb: c.in\n,\nd: e.in\n\n,\nf: g }",
        "a = {\n  b: c.in,\n  d: e.in,\n\n  f: g\n}",
    );
}

#[test]
fn documentation() {
    gives(
        "///a  \n  /// b\n\tpub let a = 1\n///   c\nlet b = 2",
        "\
///a
/// b
pub let a = 1
///   c
let b = 2
",
    );
    // One that belongs to no item (§2.3(2)) must not come to belong to one.
    gives("/// a\n;let a = 1", "/// a\n\nlet a = 1\n");
    gives("/// a\n;\n/// b\nlet a = 1", "/// a\n\n/// b\nlet a = 1\n");
    gives("/// a\n;/// b\nlet a = 1", "/// a\n/// b\n\nlet a = 1\n");
    gives(
        "/// a\n\nlet a = 1 /// b\nlet b = 1",
        "/// a\n\nlet a = 1 /// b\nlet b = 1\n",
    );
    gives(
        "type T { /// a\n a: int /// b\n}",
        "\
type T { /// a
  a: int /// b
}
",
    );
}

#[test]
fn uses() {
    gives("use a", "use a\n");
    gives("use  a . b .{c,D ,}", "use a.b.{ c, D }\n");
    gives(
        "use shop.warehouse.stock.{stock_level, reserve, release, Shelf, Warehouse, nearest_warehouse_with_stock}",
        "\
use shop.warehouse.stock.{
  stock_level,
  reserve,
  release,
  Shelf,
  Warehouse,
  nearest_warehouse_with_stock,
}
",
    );
    // Its author's line end keeps it broken (rule 4).
    gives("use a.{\nb,c,}", "use a.{\n  b,\n  c,\n}\n");
}

#[test]
fn lets() {
    gives("private let a:int=1", "private let a: int = 1\n");
    gives("let a:\nint=\n1", "let a: int = 1\n");
}

#[test]
fn functions() {
    gives("fn f(){}", "fn f() {}\n");
    gives("fn f ( ) { \n\n }", "fn f() {}\n");
    gives(
        "fn F<A,B>(a:A,b:B=1,)->A{a}",
        "fn F<A, B>(a: A, b: B = 1) -> A { a }\n",
    );
    gives("fn f() {\na }", "fn f() {\n  a\n}\n");
    gives("fn f() { a\n }", "fn f() { a }\n");
    gives("fn f() { a; b }", "fn f() {\n  a\n  b\n}\n");
    gives("fn f() {\n\n\na\n\n\n\nb\n\n}", "fn f() {\n  a\n\n  b\n}\n");
    // The body breaks before the parameters do: they are begun first, and
    // fit with what follows them up to the `{`.
    gives(
        "fn line_total(line: LinePrice, rate: decimal = 0.20) -> decimal { line.unit * line.quantity * rate + 0.005 }",
        "\
fn line_total(line: LinePrice, rate: decimal = 0.20) -> decimal {
  line.unit * line.quantity * rate + 0.005
}
",
    );
    gives(
        "fn delivery_window(order: Order, warehouse: Warehouse, carrier: Carrier, preferred: Window) -> Window { a }",
        "\
fn delivery_window(
  order: Order,
  warehouse: Warehouse,
  carrier: Carrier,
  preferred: Window,
) -> Window { a }
",
    );
}

/// Brackets in a return type are the last of a header to break: the parameters
/// are measured with the whole type, and on to the brace of the body.
#[test]
fn a_return_type_with_brackets() {
    for (open, close, broken) in [
        ("{ b: ", " }", "{\n  b: @\n}"),
        ("[", "]", "[\n  @\n]"),
        ("str(a: ", ")", "str(\n  a: @\n)"),
        ("(A) -> [", "]", "(A) -> [\n  @\n]"),
    ] {
        let used = open.len() + close.len() + " {".len();
        let whole = format!("{open}@{close}");
        up_to(
            100 - "fn f(a: A) -> ".len() - used,
            &format!("fn f(a: A) -> {whole} {{ x }}"),
            &format!("fn f(a: A) -> {whole} {{\n  x\n}}\n"),
            &format!("fn f(\n  a: A,\n) -> {whole} {{ x }}\n"),
        );
        // Beyond the full line behind the closing token, only the type breaks.
        up_to(
            100 - ") -> ".len() - used,
            &format!("fn f(a: A) -> {whole} {{ x }}"),
            &format!("fn f(\n  a: A,\n) -> {whole} {{\n  x\n}}\n"),
            &format!("fn f(a: A) -> {broken} {{ x }}\n"),
        );
        // Without a parameter there is nothing else to break.
        up_to(
            100 - "fn f() -> ".len() - used,
            &format!("fn f() -> {whole} {{ x }}"),
            &format!("fn f() -> {whole} {{\n  x\n}}\n"),
            &format!("fn f() -> {broken} {{ x }}\n"),
        );
    }
    // A type that is too wide in either place counts up to its first bracket,
    // so the parameters are broken only if that does not fit.
    let m = "M".repeat(90);
    up_to(
        86,
        &format!("fn f(#: A) -> {{ b: {m} }} {{ x }}"),
        &format!("fn f(#: A) -> {{\n  b: {m}\n}} {{ x }}\n"),
        &format!("fn f(\n  #: A,\n) -> {{\n  b: {m}\n}} {{ x }}\n"),
    );
    // Not up to a pair that holds nothing, which cannot break.
    up_to(
        80,
        &format!("fn f(#: A) -> () -> {{ b: {m} }} {{ x }}"),
        &format!("fn f(#: A) -> () -> {{\n  b: {m}\n}} {{ x }}\n"),
        &format!("fn f(\n  #: A,\n) -> () -> {{\n  b: {m}\n}} {{ x }}\n"),
    );
    // Type arguments count with what they hold.
    let header = "fn f(a: A) -> map<@, [B]> {";
    up_to(
        74,
        &format!("{header} x }}"),
        &format!("{header}\n  x\n}}\n"),
        "fn f(\n  a: A,\n) -> map<@, [B]> { x }\n",
    );
    // The type of a function is no declaration: its first pair that does not
    // fit breaks.
    let a = "A".repeat(40);
    up_to(
        38,
        &format!("type T = ({a}) -> {{ c: @ }}"),
        &format!("type T = ({a}) -> {{ c: @ }}\n"),
        &format!("type T = ({a}) -> {{\n  c: @\n}}\n"),
    );
}

/// A pair in the type that its author broke, or a comment, is broken wherever
/// it stands. The parameters stay whole then if its first bracket fits too.
#[test]
fn a_return_type_that_is_broken_whatever_fits() {
    up_to(
        86,
        "fn f(#: A) -> {\nb: B } { x }",
        "fn f(#: A) -> {\n  b: B\n} { x }\n",
        "fn f(\n  #: A,\n) -> {\n  b: B\n} { x }\n",
    );
    up_to(
        86,
        "fn f(#: A) -> { b: B // c\n} { x }",
        "fn f(#: A) -> {\n  b: B // c\n} { x }\n",
        "fn f(\n  #: A,\n) -> {\n  b: B // c\n} { x }\n",
    );
    // A comment behind the bracket is on its line.
    up_to(
        81,
        "fn f(#: A) -> { // c\nb: B } { x }",
        "fn f(#: A) -> { // c\n  b: B\n} { x }\n",
        "fn f(\n  #: A,\n) -> { // c\n  b: B\n} { x }\n",
    );
    // A list around braces that their author broke has the width that it has
    // on one line.
    up_to(
        75,
        "fn f(#: A) -> [{\nb: B }] { x }",
        "fn f(#: A) -> [{\n  b: B\n}] { x }\n",
        "fn f(#: A) -> [\n  {\n    b: B\n  }\n] { x }\n",
    );
    // Line ends elsewhere in the braces are no reason to break them.
    gives(
        "fn f(a: A) -> { b: B,\nc: C\n} { x }",
        "fn f(a: A) -> { b: B, c: C } { x }\n",
    );
    // A comment before the type ends the line of the parameters.
    up_to(
        83,
        "fn f(#: A) -> // c\n{ b: B } { x }",
        "fn f(#: A) -> // c\n  { b: B } { x }\n",
        "fn f(\n  #: A,\n) -> // c\n  { b: B } { x }\n",
    );
    // So does one between the parts of the type. The parameters stay whole as
    // long as what comes up to its first bracket fits, and that breaks first.
    let source = "fn f(#: A) -> (A) -> // c\n[B] { x }";
    let first = "fn f(#: A) -> (\n  A\n) -> // c\n  [B] { x }\n";
    up_to(
        76,
        source,
        "fn f(#: A) -> (A) -> // c\n  [B] { x }\n",
        first,
    );
    up_to(
        86,
        source,
        first,
        "fn f(\n  #: A,\n) -> (A) -> // c\n  [B] { x }\n",
    );
}

/// Braces among the parameters that their author broke count with their width
/// on one line, and a literal of several lines line by line.
#[test]
fn a_return_type_behind_parameters_of_several_lines() {
    up_to(
        70,
        "fn f(a: {\nb: B }) -> { c: @ } { x }",
        "fn f(a: {\n  b: B\n}) -> { c: @ } { x }\n",
        "fn f(\n  a: {\n    b: B\n  },\n) -> { c: @ } { x }\n",
    );
    up_to(
        83,
        "fn f(a: A = \"\nbb\") -> { c: @ } { x }",
        "fn f(a: A = \"\nbb\") -> { c: @ } {\n  x\n}\n",
        "fn f(\n  a: A = \"\nbb\",\n) -> { c: @ } {\n  x\n}\n",
    );
    // One in the type ends a line there.
    up_to(
        78,
        "fn f(#: A) -> str(a: \"b\nc\") { x }",
        "fn f(#: A) -> str(a: \"b\nc\") { x }\n",
        "fn f(\n  #: A,\n) -> str(a: \"b\nc\") { x }\n",
    );
    // The type is broken wherever it begins if the lines after that one do not
    // fit, and the parameters stay if they fit up to its bracket.
    let a = "a".repeat(77);
    up_to(
        96,
        &format!("fn f({a}: A) -> str(a: \"bbb\n#\") {{ x }}"),
        &format!("fn f(\n  {a}: A,\n) -> str(a: \"bbb\n#\") {{\n  x\n}}\n"),
        &format!("fn f({a}: A) -> str(\n  a: \"bbb\n#\"\n) {{ x }}\n"),
    );
    up_to(
        93,
        &format!("fn f({a}: A) -> str(a: \"bbb\n#\", b: \"\n\") {{ x }}"),
        &format!("fn f(\n  {a}: A,\n) -> str(a: \"bbb\n#\", b: \"\n\") {{ x }}\n"),
        &format!("fn f({a}: A) -> str(\n  a: \"bbb\n#\",\n  b: \"\n\"\n) {{ x }}\n"),
    );
}

/// The function of a client has a path behind its type, and may have options.
#[test]
fn the_return_type_of_a_function_of_a_client() {
    let client = |member: &str| format!("client c {{\n{member}\n}}\n");
    let source = client("fn f(a: A) -> [@] = get \"/b\"");
    let broken = client("  fn f(\n    a: A,\n  ) -> [@] = get \"/b\"");
    up_to(
        71,
        &source,
        &client("  fn f(a: A) -> [@] = get \"/b\""),
        &broken,
    );
    up_to(
        80,
        &source,
        &broken,
        &client("  fn f(a: A) -> [\n    @\n  ] = get \"/b\""),
    );
    // With options it is measured up to their brace.
    up_to(
        64,
        &client("fn f(a: A) -> [@] = get \"/b\" with { d: e }"),
        &client("  fn f(a: A) -> [@] = get \"/b\" with {\n    d: e\n  }"),
        &client("  fn f(\n    a: A,\n  ) -> [@] = get \"/b\" with { d: e }"),
    );
}

#[test]
fn types() {
    gives("type T{}", "type T {}\n");
    gives("type T<A>=map<str,[A]>?", "type T<A> = map<str, [A]>?\n");
    gives(
        "type T{a:int,b ? :str(1..40,re\"a\",max:5)?=null,...U,require a>1 else\"m\",}",
        "type T { a: int, b?: str(1..40, re\"a\", max: 5)? = null, ...U, require a > 1 else \"m\" }\n",
    );
    gives("type T{\na:int,b:int}", "type T {\n  a: int\n  b: int\n}\n");
    gives(
        "type T{\na:int\n\n\nb:int,c:int}",
        "type T {\n  a: int\n\n  b: int\n  c: int\n}\n",
    );
    gives(
        "type LinePrice { sku: str, quantity: int, unit: decimal, currency: str, note: str?, discount: decimal }",
        "\
type LinePrice {
  sku: str
  quantity: int
  unit: decimal
  currency: str
  note: str?
  discount: decimal
}
",
    );
    gives(
        "type T { require first_quantity_of_the_order + second_quantity_of_the_order < 1000000 else \"too many of them\" }",
        "\
type T {
  require first_quantity_of_the_order + second_quantity_of_the_order < 1000000
    else \"too many of them\"
}
",
    );
    gives(
        "type T=(int,[str](..5))->{a:int}",
        "type T = (int, [str](..5)) -> { a: int }\n",
    );
    gives("type T = ( int ? ) ?", "type T = (int?)?\n");
    gives(
        "type T=int(-1 .. 5,1 ..,..<-2)",
        "type T = int(-1..5, 1.., ..<-2)\n",
    );
    gives(
        "type T=shop . Order .{a?,b,c ? .{d},...U}",
        "type T = shop.Order.{ a?, b, c? .{ d }, ...U }\n",
    );
    // Rule 5: no `,` where a line end will do; rule 4: the author's line end.
    gives(
        "type T = Order.{\na, b.{ c }, d }",
        "type T = Order.{\n  a\n  b.{ c }\n  d\n}\n",
    );
}

#[test]
fn type_arguments_are_not_broken() {
    // A line end in `< >` is white space to the parser only while the line is
    // unfinished, so there is none, and the line stays long (rule 1).
    let long = "type T = map<warehouse.ReservationIdentifier, warehouse.ReservationOfSeveralItems, another.TypeName>";
    stay(&[&format!("{long}\n")]);
}

#[test]
fn enums_and_errors() {
    gives("enum E{a}", "enum E { a }\n");
    gives("enum E<T>{a(x:T,),b\nc}", "enum E<T> { a(x: T), b, c }\n");
    gives("enum E{\na,b(x:int)}", "enum E {\n  a\n  b(x: int)\n}\n");
    gives("error E->404", "error E -> 404\n");
    gives("error E()->404", "error E() -> 404\n");
    gives(
        "error E(a:int,b:str)->\n422",
        "error E(a: int, b: str) -> 422\n",
    );
}

#[test]
fn tables() {
    gives("table T{}", "table T {}\n");
    gives(
        "table T as \"t\"{id:id key,a:U via b cascade,index(a,b),unique(a),policy read=it.a}",
        "table T as \"t\" { id: id key, a: U via b cascade, index(a, b), unique(a), policy read = it.a }\n",
    );
    gives(
        "table T{\nid:id key\n\ntotal:decimal=0 as \"sum\"\nrequire total>=0 else\"m\"}",
        "table T {\n  id: id key\n\n  total: decimal = 0 as \"sum\"\n  require total >= 0 else \"m\"\n}\n",
    );
}

#[test]
fn routes() {
    gives("get  \"/\"{a}", "get \"/\" { a }\n");
    gives("ws \"/x\"(){}", "ws \"/x\" () {}\n");
    gives("get \"/x\"=>a . b", "get \"/x\" => a.b\n");
    gives(
        "post \"/orders/{id}\"(a:int in cookies.a??1,b:B=2)with{timeout:5s}{a}",
        "post \"/orders/{id}\" (a: int in cookies.a ?? 1, b: B = 2) with { timeout: 5s } { a }\n",
    );
    gives(
        "patch \"/warehouses/{warehouse}/shelves/{shelf}\" (warehouse: id<Warehouse>, shelf: int, input: ShelfUpdate) { a }",
        "\
patch \"/warehouses/{warehouse}/shelves/{shelf}\" (
  warehouse: id<Warehouse>,
  shelf: int,
  input: ShelfUpdate,
) { a }
",
    );
}

#[test]
fn groups() {
    gives("group{}", "group {}\n");
    gives(
        "group \"/a\"with{a:1}{get \"/\"=>b}",
        "group \"/a\" with { a: 1 } { get \"/\" => b }\n",
    );
    gives(
        "group { require a else b;get \"/\" => b\n\n\ngroup \"/c\" { } }",
        "\
group {
  require a else b
  get \"/\" => b

  group \"/c\" {}
}
",
    );
}

#[test]
fn other_declarations() {
    gives("context a:User?{b}", "context a: User? { b }\n");
    gives(
        "job a(b:int)with{every:5m}{c}",
        "job a(b: int) with { every: 5m } { c }\n",
    );
    gives("on a . Paid(e){f}", "on a.Paid (e) { f }\n");
    gives("on Paid(e)with{a}{f}", "on Paid (e) with { a } { f }\n");
    gives("on Paid with{a:1}=>b . c", "on Paid with { a: 1 } => b.c\n");
    gives("client a{}", "client a {}\n");
    gives(
        "client a with{b:\"c\"}{fn f(a:int)->B=get \"/{a}\"with{c:1}}",
        "client a with { b: \"c\" } { fn f(a: int) -> B = get \"/{a}\" with { c: 1 } }\n",
    );
    gives(
        "client a{fn f()=get \"/\";fn g()=post \"/\"}",
        "client a {\n  fn f() = get \"/\"\n  fn g() = post \"/\"\n}\n",
    );
    gives("test \"a\"{b}", "test \"a\" { b }\n");
}

#[test]
fn statements() {
    statement("let a:int=1", "let a: int = 1");
    statement("let{a,b:c,}=d", "let { a, b: c } = d");
    statement("let {\na, b } = c", "let {\n  a,\n  b,\n} = c");
    statement("let[a,b,...c]=d", "let [a, b, ...c] = d");
    statement("var a:int=1", "var a: int = 1");
    statement("a . b[c ] . d+=1", "a.b[c].d += 1");
    statement("a=\n1", "a = 1");
    statement("for a,b in c{d}", "for a, b in c { d }");
    statement("while!a{b}", "while !a { b }");
    statement("return", "return");
    statement("return  a", "return a");
    statement("return\n(a)", "return\n(a)");
    statement("break;continue", "break\ncontinue");
    statement("require a", "require a");
    statement("require a else b(c)", "require a else b(c)");
    statement("defer a()", "defer a()");
    statement("parallel{a}", "parallel { a }");
    statement(
        "require input.lines.length <= 100 && input.lines.length > 0 else TooManyLines(limit: 100, found: 1, b: 2)",
        "require input.lines.length <= 100 && input.lines.length > 0\n  else TooManyLines(limit: 100, found: 1, b: 2)",
    );
    // `[ ]` that binds takes no `,` at its end (§3.5).
    statement(
        "let [first_warehouse_with_stock, second_warehouse_with_stock, third_warehouse_with_stock, ...others] = a",
        "\
let [
  first_warehouse_with_stock,
  second_warehouse_with_stock,
  third_warehouse_with_stock,
  ...others
] = a",
    );
}

#[test]
fn operators() {
    statement("a  +b*  - c/!d%e", "a + b * -c / !d % e");
    statement("a==b&&c!=d||e<f??g", "a == b && c != d || e < f ?? g");
    statement("a  ..b", "a..b");
    statement("a ..< b", "a..<b");
    // These would be read as another token without the space.
    statement("a .. .b", "a.. .b");
    statement("a .. <b/>", "a.. <b />");
    statement("a .. <>b</>", "a.. <>b</>");
    statement("a in b", "a in b");
    statement("a is.b(c)|_", "a is .b(c) | _");
    statement("throw  a(b)", "throw a(b)");
    // Two tokens that would be one stay apart (§2.8).
    statement("a.. .b", "a.. .b");
    statement(
        "let a = first_condition_here && second_condition_here || third_condition_here && fourth_condition_here",
        "\
let a = first_condition_here && second_condition_here
  || third_condition_here && fourth_condition_here",
    );
    statement(
        "let a = first_quantity_of_the_order + second_quantity_of_the_order + third_quantity_of_the_order_x + 1",
        "\
let a = first_quantity_of_the_order +
  second_quantity_of_the_order +
  third_quantity_of_the_order_x +
  1",
    );
    statement(
        "let a = first_quantity_of_the_order_with_a_name + second_quantity_of_the_order == third_quantity_of_it",
        "\
let a = first_quantity_of_the_order_with_a_name + second_quantity_of_the_order ==
  third_quantity_of_it",
    );
    statement(
        "let a = customer.preferred_warehouse ?? order.nearest_warehouse ?? company.default_warehouse ?? null_one",
        "\
let a = customer.preferred_warehouse
  ?? order.nearest_warehouse
  ?? company.default_warehouse
  ?? null_one",
    );
}

#[test]
fn chains() {
    statement("a . b ?. c [ d ] ( e ) . f", "a.b?.c[d](e).f");
    statement("a\n.b\n?.c", "a.b?.c");
    statement(
        "let a = orders.filter(it.total > 100).map(it.customer.name).sort().join(\", \").trim().to_upper_case()",
        "\
let a = orders.filter(it.total > 100)
  .map(it.customer.name)
  .sort()
  .join(\", \")
  .trim()
  .to_upper_case()",
    );
    statement(
        "let a = Order.where(customer: customer).order_by(it.placed_at).{ id, customer.{ name, email } } ?? nothing",
        "\
let a = Order.where(customer: customer).order_by(it.placed_at).{ id, customer.{ name, email } }
  ?? nothing",
    );
    // The body holds two statements, so its pair is broken; the chain fits.
    statement(
        "let a = b.map(x => { c(x); d(x) }).sum()",
        "\
let a = b.map(x => {
  c(x)
  d(x)
}).sum()",
    );
    // A projection is a link of the chain, before and after another.
    let n = "n".repeat(80);
    statement(
        &format!("a.b(c).{{ d, e }}.f.{{ {n} }}.g[h].{{ i }}"),
        &format!("a.b(c)\n  .{{ d, e }}\n  .f.{{ {n} }}\n  .g[h].{{ i }}"),
    );
}

#[test]
fn projections() {
    statement("a.{b,c:d,e.{f},...G,}", "a.{ b, c: d, e.{ f }, ...G }");
    statement("a.{\nb, c }", "a.{\n  b\n  c\n}");
    statement("a.{ b.c(d), e }", "a.{ b.c(d), e }");
    // An entry of a name and its suffixes is a chain like any other, and so is
    // the value of one.
    let (n, m) = ("n".repeat(48), "m".repeat(48));
    for entry in ["b.d", "b: c.d"] {
        statement(
            &format!("a.{{ {entry}({n}).e({m})?.f }}"),
            &format!("a.{{\n  {entry}({n})\n    .e({m})\n    ?.f\n}}"),
        );
    }
}

#[test]
fn calls() {
    statement("f ( a,b : c, )", "f(a, b: c)");
    statement(
        "create_reservation(warehouse: nearest, lines: input.lines, customer: customer.id, expires_at: tomorrow)",
        "\
create_reservation(
  warehouse: nearest,
  lines: input.lines,
  customer: customer.id,
  expires_at: tomorrow,
)",
    );
    // Rule 6: what ends the last argument is broken instead.
    statement(
        "orders.each(order => send_the_confirmation_of(order, to: order.customer.email, copy: warehouse.email, a: b))",
        "\
orders.each(order => send_the_confirmation_of(
  order,
  to: order.customer.email,
  copy: warehouse.email,
  a: b,
))",
    );
    statement(
        "Order.insert({ customer: customer.id, lines: input.lines, total: total, currency: customer.currency, a: b })",
        "\
Order.insert({
  customer: customer.id
  lines: input.lines
  total: total
  currency: customer.currency
  a: b
})",
    );
    // Not a pair that holds nothing: there is no place to break it at.
    for (width, layout) in [(91, "f(b.#())"), (92, "f(\n  b.#(),\n)")] {
        let n = "n".repeat(width);
        statement(&format!("f(b.{n}())"), &layout.replace('#', &n));
    }
    // Not where something before it is broken.
    statement(
        "f({ a; b }, x => { c; d })",
        "\
f(
  {
    a
    b
  },
  x => {
    c
    d
  },
)",
    );
}

/// A call stays closed around the pair its last argument ends with if all that
/// is before it fits, up to the last column.
#[test]
fn a_call_closed_around_its_last_argument() {
    for (width, closed) in [(85, true), (86, false)] {
        let n = "n".repeat(width);
        let layout = format(&format!("fn f() {{\ng({n}, a, b => {{ c; d }})\n}}"));
        let lines = format!("  g({n}, a, b => {{\n    c\n    d\n  }})\n");
        assert_eq!(layout.contains(&lines), closed, "{layout}");
        assert_eq!(layout.contains("  g(\n"), !closed, "{layout}");
    }
    // An argument before it that must be broken does not fit. One with
    // no such need is measured whole, though its author broke it.
    statement(
        "f({ a; e }, b => { c; d })",
        "f(\n  {\n    a\n    e\n  },\n  b => {\n    c\n    d\n  },\n)",
    );
    statement(
        "f({\na: 1 }, b => { c; d })",
        "f({\n  a: 1\n}, b => {\n  c\n  d\n})",
    );
    // Operators around it stay on their line, if what follows the call fits
    // beside the closers.
    for (width, closed) in [(84, true), (85, false)] {
        let n = "n".repeat(width);
        let layout = format(&format!("fn f() {{\ng(a + {{ b; c }}) catch _ => {n}\n}}"));
        let lines = format!("  g(a + {{\n    b\n    c\n  }}) catch _ => {n}\n");
        assert_eq!(layout.contains(&lines), closed, "{layout}");
        assert_eq!(layout.contains("  g(\n    a + {\n"), !closed, "{layout}");
    }
}

/// The author can break braces that would fit. A bracket or tag around them is
/// measured with their width unbroken: up to the full line it stays whole, and
/// beyond that it is broken even where each of its lines would fit.
#[test]
fn around_braces_that_their_author_broke() {
    statement("f({\na: 1, b: 2 }, 3)", "f({\n  a: 1\n  b: 2\n}, 3)");
    statement("[{\na: 1, b: 2 }, c]", "[{\n  a: 1\n  b: 2\n}, c]");
    statement("(a ?? {\nb: 1 })", "(a ?? {\n  b: 1\n})");
    statement(
        "f(x => {\na }, g({\nb: 1 }, c), d)",
        "f(x => {\n  a,\n}, g({\n  b: 1\n}, c), d)",
    );
    statement(
        "<p a={{\nb: 1 }} c=\"d\"/>",
        "<p a={{\n    b: 1\n}} c=\"d\" />",
    );
    // Two statements or a comment break them whatever the author did.
    statement("[{ a; b }, c]", "[\n  {\n    a\n    b\n  },\n  c,\n]");
    statement(
        "[{ // a\nb: 1 }, c]",
        "[\n  { // a\n    b: 1\n  },\n  c,\n]",
    );
    // A call and a list, as long as the line is wide, and one longer.
    for (open, close, most) in [("ff(", ")", 42), ("[", "]", 44)] {
        let (n, m) = ("n".repeat(40), "m".repeat(most));
        statement(
            &format!("{open}{{\na: 1 }}, {n}, {m}{close}"),
            &format!("{open}{{\n  a: 1\n}}, {n}, {m}{close}"),
        );
        statement(
            &format!("{open}{{\na: 1 }}, {n}, {m}m{close}"),
            &format!("{open}\n  {{\n    a: 1\n  }},\n  {n},\n  {m}m,\n{close}"),
        );
    }
}

/// Behind braces that their author broke, the pair that a call ends with
/// begins further to the left than on one line. If it fits there it is not
/// broken, so the call cannot stay closed around it.
#[test]
fn a_last_pair_behind_braces_that_their_author_broke() {
    let head = "let line = moor_beside_the_northern_quay";
    for last in [
        "label(\"Upper Harbour Street\", 14, \"second\")",
        "{ town: \"Upper Harbour Street\", door: 14, floor: 2 }",
        "pier => { label(\"Upper Harbour Street\", pier) }",
        "berth(14, label(\"Upper Harbour Street\", \"second\"))",
    ] {
        statement(
            &format!("{head}({{\nname: \"Ada\", crew: 4 }}, {last})"),
            &format!("{head}(\n  {{\n    name: \"Ada\"\n    crew: 4\n  }},\n  {last},\n)"),
        );
        // The call around that one ends with a pair that is broken.
        statement(
            &format!("{head}(g({{\nname: \"Ada\", crew: 4 }}, {last}))"),
            &format!("{head}(g(\n  {{\n    name: \"Ada\"\n    crew: 4\n  }},\n  {last},\n))"),
        );
    }
    // It is measured with all that follows it on its line, up to the full
    // line; one longer, it is broken, and the call stays closed.
    let after = " catch _ => d";
    for (open, close, after, most) in [
        ("f(", ")", "", 88),
        ("f(", ")", after, 75),
        ("g(f(", "))", after, 74),
    ] {
        let n = "n".repeat(most);
        statement(
            &format!("{open}{{\na: 1 }}, h({n}, b){close}{after}"),
            &format!("{open}\n  {{\n    a: 1\n  }},\n  h({n}, b),\n{close}{after}"),
        );
        statement(
            &format!("{open}{{\na: 1 }}, h({n}n, b){close}{after}"),
            &format!("{open}{{\n  a: 1\n}}, h(\n  {n}n,\n  b,\n){close}{after}"),
        );
    }
    // In markup the closing token stands where the line began, less deep than
    // the call.
    let n = "n".repeat(82);
    gives(
        &format!("let a = <p>{{f({{\nb: 1 }}, h({n}, c, d))}}</p>"),
        &format!(
            "let a = <p>{{f(\n      {{\n        b: 1\n      }},\n      h({n}, c, d),\n)}}</p>\n"
        ),
    );
    gives(
        &format!("let a = <p>{{f({{\nb: 1 }}, h({n}n, c, d))}}</p>"),
        &format!(
            "let a = <p>{{f({{\n      b: 1\n}}, h(\n      {n}n,\n      c,\n      d,\n))}}</p>\n"
        ),
    );
}

/// A call stays closed around a pair that its author broke too, though it would
/// fit on one line behind the other.
#[test]
fn a_last_pair_that_its_author_broke_behind_another() {
    for (width, fits) in [(82, true), (83, false)] {
        let n = "n".repeat(width);
        let closed = format!("f({{\n  a: 1\n}}, b => {{\n  c({n})\n}})");
        let open = format!("f(\n  {{\n    a: 1\n  }},\n  b => {{ c({n}) }},\n)");
        statement(&format!("f({{\na: 1 }}, b => {{\nc({n}) }})"), &closed);
        statement(
            &format!("f({{\na: 1 }}, b => {{ c({n}) }})"),
            if fits { &open } else { &closed },
        );
    }
    // Or one that must be broken.
    statement(
        "f({\na: 1 }, g({ b; c }, d))",
        "f({\n  a: 1\n}, g(\n  {\n    b\n    c\n  },\n  d,\n))",
    );
    let n = "n".repeat(80);
    // Also where that is the end of the last pair, a call.
    statement(
        &format!("f({{\na: 1 }}, g(b => {{\nc({n}) }}))"),
        &format!("f({{\n  a: 1\n}}, g(b => {{\n  c({n})\n}}))"),
    );
    // One that stands in the same argument as the other is a level deeper if
    // the call is open. So it must fit there too, or it would not stay whole.
    let closed = "f({\n  a: 1\n}.b({\n  c: #\n}))";
    statement_up_to(
        83,
        "f({\na: 1 }.b({ c: # }))",
        "f(\n  {\n    a: 1\n  }.b({ c: # }),\n)",
        closed,
    );
    statement_up_to(83, "f({\na: 1 }.b({\nc: # }))", closed, closed);
    // What follows the call is behind its closing token there.
    let after = " catch _ => ddddddddd";
    let closed = format!("{closed}{after}");
    statement_up_to(
        64,
        &format!("f({{\na: 1 }}.b({{ c: # }})){after}"),
        &format!("f(\n  {{\n    a: 1\n  }}.b({{ c: # }}),\n){after}"),
        &closed,
    );
    statement_up_to(
        64,
        &format!("f({{\na: 1 }}.b({{\nc: # }})){after}"),
        &closed,
        &closed,
    );
}

/// Operators around the last pair would be broken before it if they do not fit
/// with all that follows the call, however many calls end there.
#[test]
fn operators_around_the_last_pair_of_calls_in_each_other() {
    statement_up_to(
        49,
        "let b = g(f(a, x ?? h(#, 1))) catch _ => ddddddddd",
        "let b = g(f(a, x ?? h(#, 1))) catch _ => ddddddddd",
        "let b = g(f(\n  a,\n  x ?? h(#, 1),\n)) catch _ => ddddddddd",
    );
}

/// Programs in which a pair was broken that fits, for the braces before it.
#[test]
fn small_calls_behind_braces_that_their_author_broke() {
    let n = "n".repeat(35);
    for value in [
        format!("(a // c\n+ ({n}n + {n} catch e => f(f(c {{\nd }}, f(a, b))).b().n()))"),
        format!("f(f((n + n catch e => c {{\nd }}), f({n}{n}, x.y().z()))).b().n()"),
        format!(
            "f(f(f(\"g\nh\"), a), f((n + {n}n catch e => c {{\nd }}), (a ?? c {{\nd }} ?? x.y().z())))"
        ),
        format!(
            "f(f((a + c {{\nd }} + c {{\nd }}), (nnnnnnnnnn + nnnnnnn catch e => {n}))).b().n()"
        ),
        format!("(n + n catch e => (n + {n}nnnnnn catch e => f(c {{\nd }}, c {{\nd }}, f(a, b))))"),
        format!("f((n + n catch e => c {{\nd }}), (n + {n} catch e => x.y().z()))"),
    ] {
        for levels in 0..8 {
            let (open, close) = ("if a {\n".repeat(levels), "}\n".repeat(levels));
            format(&format!("fn f() {{\n{open}b = {value}\n{close}}}"));
        }
    }
}

/// A literal of two lines is not on the line that the call begins.
#[test]
fn a_call_after_lines_of_a_literal() {
    gives(
        "fn f() {\n  g(\"a\n b\", x => { c; d })\n}",
        "\
fn f() {
  g(
    \"a
 b\",
    x => {
      c
      d
    },
  )
}
",
    );
}

#[test]
fn the_width() {
    let list = |name: &str| format!("let a = [{name}, bbbb]");
    let name = "a".repeat(100 - list("").len());
    let fits = list(&name);
    assert_eq!(fits.len(), 100);
    gives(&fits, &format!("{fits}\n"));
    // Scalar values are counted, not bytes.
    let text = format!("\"{}\"", "é".repeat(name.len() - 2));
    gives(&list(&text), &format!("{}\n", list(&text)));
    // It is the whole line that counts, not what the list takes of it.
    for (width, fits) in [(93, true), (94, false)] {
        let n = "n".repeat(width);
        let one = format!("fn f() {{\n  [{n}, a]\n  x\n}}\n");
        assert_eq!(format(&one) == one, fits, "{width}");
    }
    // The lines of a literal are measured one by one, without their ends.
    let n = "n".repeat(90);
    let one = format!("let a = [\"{n}\r\nb\", c]\n");
    gives(&one, &one);
    stay(&["let a = [\"b\nc\", d]\n", "let a = [<p>\n  b\n</p>, d]\n"]);
    let wide = list(&format!("{name}a"));
    gives(&wide, &format!("let a = [\n  {name}a,\n  bbbb,\n]\n"));
}

#[test]
fn trailing_blocks() {
    statement("a{it.b}", "a { it.b }");
    statement("a.map{x=>x}", "a.map { x => x }");
    statement("a.fold(0){a,_=>a}", "a.fold(0) { a, _ => a }");
    statement("a{}", "a {}");
    statement("a{x=>}", "a { x => }");
    statement("a { x => b; c }", "a { x =>\n  b\n  c\n}");
    // The line end after the parameters counts, and none before them.
    statement("a { x =>\n b }", "a { x =>\n  b\n}");
    statement("a {\n x => b }", "a { x => b }");
    statement("a {\n b }", "a {\n  b\n}");
    // The one after a separator does not.
    statement("a { ;\n b }", "a { b }");
    statement("a {\n; b }", "a {\n  b\n}");
    // Without its `;` the function would be the block's parameters, unless it
    // has some.
    statement("a { ; x => b }", "a { ; x => b }");
    statement("a { ; _ => b }", "a { ; _ => b }");
    statement("a { x => ; y => b }", "a { x => y => b }");
    // It keeps it when it is broken. Parameters in brackets are no names alone,
    // and before a function that a block of another kind begins with it goes.
    statement("a { ; x => b; c }", "a {\n  ; x => b\n  c\n}");
    statement("a { ; (x) => b }", "a { (x) => b }");
    statement("a { ; (x, y) => b }", "a { (x, y) => b }");
    statement("a { ; () => b }", "a { () => b }");
    statement("a { ; x.y }", "a { x.y }");
    statement("let a = { ; x => b }", "let a = { x => b }");
    statement("if a { ; x => b }", "if a { x => b }");
    gives("fn f() { ; x => b }", "fn f() { x => b }\n");
}

/// With parameters and no statement there is no place to break the pair at.
/// What stands before it on its line is broken, or nothing is.
#[test]
fn a_trailing_block_of_parameters_alone() {
    statement("a { x, y =>\n}", "a { x, y => }");
    statement_up_to(
        83,
        "#(a) { b, c => }",
        "#(a) { b, c => }",
        "#(\n  a,\n) { b, c => }",
    );
    statement_up_to(88, "# { b, c => }", "# { b, c => }", "# { b, c => }");
}

#[test]
fn lambdas() {
    statement("let a=x=>x+1", "let a = x => x + 1");
    statement("let a=( )=>1", "let a = () => 1");
    statement("let a=(x,y:int,)=>{x}", "let a = (x, y: int) => { x }");
    statement("let a=_=>b", "let a = _ => b");
}

#[test]
fn handlers() {
    statement("a catch e=>b", "a catch e => b");
    statement("a catch{.b(c)=>d,_=>e}", "a catch { .b(c) => d, _ => e }");
    statement(
        "f({ a; b }) catch {\n.b => c }",
        "\
f({
  a
  b
}) catch {
  .b => c
}",
    );
    // As in `matches`, no line begins with the `.` of a chain.
    let (n, m) = ("n".repeat(48), "m".repeat(48));
    statement(
        &format!("a catch {{ _ => b.{n}().{m}().d() }}"),
        &format!("a catch {{\n  _ => b.{n}().{m}().d()\n}}"),
    );
}

#[test]
fn matches() {
    // A `-` that begins a bound or a literal stays beside it.
    stay(&[
        "fn f() { match a { -3..<-1 => b, -1 => c } }\n",
        "fn f() { match a { -5..-1 => b, 0 | -1.5 => c } }\n",
    ]);
    statement("match a{_=>b}", "match a { _ => b }");
    statement(
        "match a{0|-1=>b,2 .. 5 if c=>d,\"x\"=>e}",
        "match a { 0 | -1 => b, 2..5 if c => d, \"x\" => e }",
    );
    statement(
        "match a {\n.b(c,d:_)=>{ e }\n\n\nf . G=>h,}",
        "match a {\n  .b(c, d: _) => { e }\n\n  f.G => h\n}",
    );
    statement(
        "match a { {b,c:[d,...],}=>1, [...r]=>2, []=>3 }",
        "match a { { b, c: [d, ...] } => 1, [...r] => 2, [] => 3 }",
    );
    // A line that begins with `.` would begin an arm (§2.9 clause 3), so a chain
    // that stands directly in one is broken inside its brackets only.
    statement(
        "match a { _ => orders.filter(it.total > 100).map(it.customer.name).sort().join(\", \").trim().to_upper() }",
        "\
match a {
  _ => orders.filter(it.total > 100).map(it.customer.name).sort().join(\", \").trim().to_upper()
}",
    );
    statement(
        "match a { _ => orders.filter(it.total > 100).map(it.customer.name).join(separator: \", \", last: \" and the last is \") }",
        "\
match a {
  _ => orders.filter(it.total > 100).map(it.customer.name).join(
    separator: \", \",
    last: \" and the last is \",
  )
}",
    );
    // A call there stays closed around its last argument as elsewhere, however
    // long that is.
    statement(
        "match a { _ => f(b, c => { d; e }), g => f({ h: i }, { j; k; l }) }",
        "\
match a {
  _ => f(b, c => {
    d
    e
  })
  g => f({ h: i }, {
    j
    k
    l
  })
}",
    );
    // Nor does a long list in the block at its end open it.
    let n = "n".repeat(60);
    statement(
        &format!("match a {{ _ => f(b => {{ [{n}, {n}, c]; d }}) }}"),
        &format!(
            "\
match a {{
  _ => f(b => {{
    [
      {n},
      {n},
      c,
    ]
    d
  }})
}}"
        ),
    );
    let body = "    b\n".repeat(100);
    statement(
        &format!("match a {{ _ => f(b => {{ {body} }}) }}"),
        &format!("match a {{\n  _ => f(b => {{\n{body}  }})\n}}"),
    );
}

/// Only the `.` of a chain would begin an arm. Operators break in the value of
/// an arm and in its condition as they do elsewhere, a level deeper than it.
#[test]
fn operators_in_an_arm() {
    // The head of an arm, and what follows the first operand if the line has
    // room for it, up to the last column; and what does if it has not.
    for (head, whole, broken) in [
        ("_ => ", " ?? b", "\n    ?? b"),
        ("_ => ", " + b * c - d", " +\n    b * c -\n    d"),
        ("_ => ", " && b || c && d", " && b\n    || c && d"),
        ("_ => a && ", " && b", "\n    && b"),
        // After an operator a `.` that begins a line begins no arm.
        ("_ => ", " == .b", " ==\n    .b"),
        ("_ => ", " is .b", " is\n    .b"),
        ("_ => ", " in b", " in\n    b"),
        ("_ if ", " && b => c", "\n    && b => c"),
        // A chain is not broken, whatever it stands in.
        (
            "_ => ",
            ".b().c() ?? d.e().f()",
            ".b().c()\n    ?? d.e().f()",
        ),
        ("_ => ", ".b().c() + d", ".b().c() +\n    d"),
        // They break before the brackets in them do.
        ("_ => f(", ") ?? g(b, c)", ")\n    ?? g(b, c)"),
        ("_ => { a: 1 }.b(", ") ?? c", ")\n    ?? c"),
    ] {
        let most = 100 - "    ".len() - head.len() - whole.len();
        // All of them break where one does.
        let first = head.replace("a && ", "a\n    && ");
        for (open, close) in [("match a {", "}"), ("a catch {", "}")] {
            statement_up_to(
                most,
                &format!("{open} {head}#{whole} {close}"),
                &format!("{open}\n  {head}#{whole}\n{close}"),
                &format!("{open}\n  {first}#{broken}\n{close}"),
            );
        }
    }
    // What is still too long on its line breaks there, but no chain.
    let n = "n".repeat(90);
    statement(
        &format!("match a {{ _ => b ?? f({n}, {n}) }}"),
        &format!("match a {{\n  _ => b\n    ?? f(\n      {n},\n      {n},\n    )\n}}"),
    );
    statement(
        &format!("match a {{ _ => {n}.b().c() ?? d.e().{n}() }}"),
        &format!("match a {{\n  _ => {n}.b().c()\n    ?? d.e().{n}()\n}}"),
    );
    // Where a comment ends a line at one of their places, they break at all.
    statement(
        "match a { _ => a // c\n?? b ?? c }",
        "match a {\n  _ => a // c\n    ?? b\n    ?? c\n}",
    );
    // The braces behind a condition that is broken belong to the arm.
    statement(
        &format!("match a {{ _ if {n} && b => c {{ d; e }}, _ => f }}"),
        &format!("match a {{\n  _ if {n}\n    && b => c {{\n    d\n    e\n  }}\n  _ => f\n}}"),
    );
}

#[test]
fn conditions() {
    statement("if a{b}", "if a { b }");
    statement(
        "if a{b}\nelse if c{d}\nelse\n{e}",
        "if a { b } else if c { d } else { e }",
    );
    statement("if a { b; c } else { d }", "if a {\n  b\n  c\n} else { d }");
}

#[test]
fn literals() {
    statement("[ ]", "[]");
    statement("[ : ]", "[:]");
    statement("[ a ,b, ]", "[a, b]");
    statement("[ a:b ,c :d, ]", "[a: b, c: d]");
    statement("f({ })", "f({})");
    statement("f({a:1,b,...c,})", "f({ a: 1, b, ...c })");
    statement("f({a:1\nb:2})", "f({ a: 1, b: 2 })");
    statement("(  a )", "(a)");
    statement("\"a  {  b  }  c\"", "\"a  {  b  }  c\"");
    // The lines of a literal are part of it (rule 9).
    gives(
        "fn f() {\n  f(\"a\n b { c\n} d\n\" ,e) }",
        "fn f() {\n  f(\"a\n b { c\n} d\n\", e)\n}\n",
    );
    statement(
        "[\"the first of the texts\", \"the second of the texts\", \"the third of all the texts\", \"the fourth one\"]",
        "\
[
  \"the first of the texts\",
  \"the second of the texts\",
  \"the third of all the texts\",
  \"the fourth one\",
]",
    );
}

/// What a `{` begins where an operand is expected is told by the two tokens
/// after it (§3.9(1)(f)). After a lone name a `,` or the closer says that it
/// is a record; a `;` or a line end says that it is a block. So the separator
/// after the name is added, stays or goes as the layout needs it.
#[test]
fn a_name_alone_in_braces() {
    statement("let a = {b}", "let a = { b }");
    statement("let a = {b,}", "let a = { b }");
    statement("let a = {\nb}", "let a = {\n  b,\n}");
    statement("let a = {\nb,\n}", "let a = {\n  b,\n}");
    statement("let a = { // c\nb}", "let a = { // c\n  b,\n}");
    statement("let a = { b, // c\n}", "let a = {\n  b, // c\n}");
    statement("let a = {b;}", "let a = { b; }");
    statement("let a = {;b}", "let a = { b; }");
    statement("let a = {b\n}", "let a = { b; }");
    statement("let a = {\nb\n}", "let a = {\n  b\n}");
    statement("let a = {\n;b;}", "let a = {\n  b\n}");
    statement("let a = { b // c\n}", "let a = {\n  b // c\n}");
    // Neither changes into the other when it does not fit.
    let name = "b".repeat(90);
    statement(
        &format!("let a = f({{ {name} }})"),
        &format!("let a = f({{\n  {name},\n}})"),
    );
    statement(
        &format!("let a = f({{ {name}; }})"),
        &format!("let a = f({{\n  {name}\n}})"),
    );
    // A name before others needs the same `,`, but nothing after the last.
    statement("let a = {\nb,c,d:1}", "let a = {\n  b,\n  c\n  d: 1\n}");
    statement("let a = {\nb;c}", "let a = {\n  b\n  c\n}");
    // Nothing else in them needs one.
    statement("let a = {\n...b}", "let a = {\n  ...b\n}");
    statement("let a = {\nb:c}", "let a = {\n  b: c\n}");
    statement("let a = {it;}", "let a = { it }");
    statement("let a = {b.c;}", "let a = { b.c }");
    // An empty block is one by its `;`.
    statement("let a = {\n}", "let a = {}");
    statement("let a = {;}", "let a = { ; }");
    statement("let a = {\n;\n}", "let a = { ; }");
    // Where only one of them can stand nothing is added: after a header,
    // after `with`, and in the block that trails a call or a name.
    gives(
        "get \"/\" with { a, } { b; }",
        "get \"/\" with { a } { b }\n",
    );
    gives(
        "get \"/\" with {\na } {\nb;}",
        "get \"/\" with {\n  a\n} {\n  b\n}\n",
    );
    gives(
        "get \"/\" with {\na,b } {}",
        "get \"/\" with {\n  a\n  b\n} {}\n",
    );
    statement("a{b;}", "a { b }");
    statement("a(){\nb;}", "a() {\n  b\n}");
    statement("if a{b;}else{;}", "if a { b } else {}");
}

#[test]
fn separators_that_stay() {
    // The next line would continue the last, or the last is unfinished
    // (§2.9 clauses 2 and 3).
    statement(
        "let a = {\nin:1,else:b,c:d.in,e:1}",
        "let a = {\n  in: 1,\n  else: b\n  c: d.in,\n  e: 1\n}",
    );
    gives("let a = b.in;let c = d", "let a = b.in;\nlet c = d\n");
    statement("a.in;b", "a.in;\nb");
    statement("a;.b", "a;\n.b");
    // A `>` that closes type arguments leaves no line unfinished.
    gives(
        "type T {\na: map<str,int>,b: int }",
        "type T {\n  a: map<str, int>\n  b: int\n}\n",
    );
    // A line that begins with `.` begins an arm where the braces hold arms.
    statement(
        "match a {\n.b => c,.d => e }",
        "match a {\n  .b => c\n  .d => e\n}",
    );
    statement(
        "a catch {\n.b => c,.d => e }",
        "a catch {\n  .b => c\n  .d => e\n}",
    );
    statement(
        "a.{\nin,else,catch,x}",
        "a.{\n  in,\n  else,\n  catch,\n  x\n}",
    );
}

#[test]
fn comments() {
    gives(
        "let a = 1//a  \n  //b\nlet b = 2",
        "let a = 1 //a\n//b\nlet b = 2\n",
    );
    gives("fn f(){// a\nb}", "fn f() { // a\n  b\n}\n");
    gives("fn f(){//a\n}", "fn f() { //a\n}\n");
    gives("fn f(){\n//a\n}", "fn f() {\n  //a\n}\n");
    gives(
        "fn f(){\n\n// a\n\n\n// b\nc\n\n// d\n\n}",
        "fn f() {\n  // a\n\n  // b\n  c\n\n  // d\n}\n",
    );
    statement("f(a, // a\nb // b\n)", "f(\n  a, // a\n  b, // b\n)");
    statement("f(a // a\n, b)", "f(\n  a // a\n  ,\n  b,\n)");
    // No blank line stays in brackets, whatever is beside it.
    statement(
        "f(\n\n// a\n\n// b\n\na,\n\n// c\n\nb\n\n// d\n\n)",
        "f(\n  // a\n  // b\n  a,\n  // c\n  b,\n  // d\n)",
    );
    statement("f(a\n, // a\nb)", "f(\n  a, // a\n  b,\n)");
    statement("let a = // a\n1", "let a = // a\n  1");
    statement("let a = b + // b\nc", "let a = b + // b\n  c");
    statement("a.b() // b\n// c\n.c()", "a.b() // b\n  // c\n  .c()");
    statement("if a { b } // b\nelse { c }", "if a { b } // b\nelse { c }");
    // So does a body, where brackets let one begin a line, but not a block
    // that is an operand.
    statement("(if a // b\n{ c })", "(\n  if a // b\n  { c }\n)");
    statement("(a // b\n{ c })", "(\n  a // b\n  { c }\n)");
    statement(
        "(a + // b\n{ c; d })",
        "(\n  a + // b\n    {\n      c\n      d\n    }\n)",
    );
    statement(
        "a { b } // b\ncatch { _ => c }",
        "a { b } // b\ncatch { _ => c }",
    );
    statement("a() // b\ncatch _ => c", "a() // b\n  catch _ => c");
    gives(
        "type T{a:int,//a\nb:int//b\n}",
        "type T {\n  a: int //a\n  b: int //b\n}\n",
    );
    // It counts for the width of its line.
    statement(
        "let a = reserve(order, warehouse) // the warehouse is the nearest one that has all the lines in stock",
        "\
let a = reserve(
  order,
  warehouse,
) // the warehouse is the nearest one that has all the lines in stock",
    );
    // With the space before it, up to the last column.
    for (width, layout) in [(90, "f(a) // #"), (91, "f(\n  a,\n) // #")] {
        let n = "n".repeat(width);
        statement(&format!("f(a) // {n}"), &layout.replace('#', &n));
    }
}

/// A comment ends its line wherever it stands, so the lines of what it is in
/// are measured one by one, each with its own indentation.
#[test]
fn comments_and_the_width() {
    let (n, m) = ("n".repeat(48), "m".repeat(48));
    // Without the two levels of its line the second would just fit.
    statement(
        &format!("a = b + // c\n{n} + {m}"),
        &format!("a = b + // c\n  {n} +\n  {m}"),
    );
    statement(
        &format!("a = b.c() // d\n.{}().{}()", &n[2..], &m[2..]),
        &format!("a = b.c() // d\n  .{}()\n  .{}()", &n[2..], &m[2..]),
    );
    // The comment behind a brace is on the line of the brace.
    for (n, m, open) in [
        (&n[..43], &m[..43], "{ // c"),
        (&n[..43], &m[..38], "{ d => // c"),
    ] {
        statement(
            &format!("a = {n} * {m} {open}\nd }}"),
            &format!("a = {n} *\n  {m} {open}\n    d\n  }}"),
        );
    }
    // So is the `:` of the empty map that holds one.
    for (width, fits) in [(89, true), (90, false)] {
        let n = "n".repeat(width);
        let first = if fits { " " } else { "\n  " };
        let layout = format(&format!("fn f() {{\na = {n} * [:\n// c\n]\n}}"));
        assert_eq!(
            layout.contains(&format!("a = {n} * [:\n")),
            fits,
            "{layout}"
        );
        assert!(layout.contains(&format!("{n} *{first}")), "{layout}");
    }
    // So is a tag that holds one: only its name is on the line it begins on.
    let n = &"n".repeat(89);
    statement(
        &format!("a = {n} + <p b={{[c, // d\n]}}/>"),
        &format!("a = {n} + <p\n  b={{[\n      c, // d\n  ]}}\n/>"),
    );
    // What holds one is broken, so what follows is on the line of its closer.
    let (n, m) = (&n[..40], &m[..40]);
    for (open, close) in [("f(", ")"), ("[", "]")] {
        statement(
            &format!("a = {open}b, // c\n{n}, {m}{close} + x * y + z"),
            &format!("a = {open}\n  b, // c\n  {n},\n  {m},\n{close} + x * y + z"),
        );
    }
    // A comment that follows the last argument is not in it.
    statement("a = f({ b: 1 } // c\n)", "a = f(\n  { b: 1 }, // c\n)");
    statement("a = f(x => { b } // c\n)", "a = f(\n  x => { b }, // c\n)");
    // An entry begins in a hole, whatever comment is before it: the line after
    // one there is a level deeper than the hole.
    for (width, end) in [(75, " "), (76, "\n          ")] {
        let n = "n".repeat(width);
        for (open, close) in [("", ""), ("[", "]")] {
            statement(
                &format!("(a // c\n+ {open}<p>{{a // d\n>= {n} && b // e\n}}</p>{close})"),
                &format!(
                    "(\n  a // c\n    + {open}<p>{{a // d\n          >= {n}{end}&& b // e\n    }}</p>{close}\n)"
                ),
            );
        }
    }
}

/// Operators of one level and the suffixes of one operand break together, so a
/// comment at one of their places breaks them at each.
#[test]
fn comments_between_operands() {
    statement(
        "a.b().c() // d\n.e().f()",
        "a.b()\n  .c() // d\n  .e()\n  .f()",
    );
    statement(
        "a.b().c()\n// d\n.e().f + g",
        "a.b()\n  .c()\n  // d\n  .e()\n  .f + g",
    );
    statement(
        "a && b // c\n&& d + e && f",
        "a\n  && b // c\n  && d + e\n  && f",
    );
    statement("a + b + // c\nd + e", "a +\n  b + // c\n  d +\n  e");
    statement(
        "a?.b().{ c } // d\n.{ e }?.f",
        "a?.b()\n  .{ c } // d\n  .{ e }\n  ?.f",
    );
    // One in an operand does not: `.b` follows a name.
    statement("a // c\n.b + d + e", "a // c\n  .b + d + e");
    statement("a + (b // c\n) + d", "a + (\n  b // c\n) + d");
    // What is around them is measured up to the first of their places, and on
    // from the last: neither the call before the comment nor the lines between
    // break the `+` around them.
    let (n, m) = ("n".repeat(50), "m".repeat(60));
    statement(
        &format!("a.f({n}).g({m}) // b\n.c().d({m}) + e"),
        &format!("a.f({n})\n  .g({m}) // b\n  .c()\n  .d({m}) + e"),
    );
    statement(
        &format!("a.f() // b\n.c({m}).d({n}) + e"),
        &format!("a.f() // b\n  .c({m})\n  .d({n}) + e"),
    );
    // The first line may begin behind a literal, and with the closing token of
    // braces that only their author broke.
    gives(
        &format!("let k = \"g\nh\".f({{\na: 1 }}).c({n}).d({n}) // b\n.e() + i"),
        &format!("let k = \"g\nh\".f({{\n  a: 1\n}})\n  .c({n})\n  .d({n}) // b\n  .e() + i\n"),
    );
    let k = "k".repeat(40);
    statement(
        &format!("a.f() // b\n.d({m}) + e({k})"),
        &format!("a.f() // b\n  .d({m}) +\n  e({k})"),
    );
    // So those that follow such operators on their last line are measured from
    // there, whatever is on the lines before it.
    let n = "n".repeat(98);
    statement(
        &format!("a // c\n&& {n} && b ?? c"),
        &format!("a // c\n  && {n}\n  && b ?? c"),
    );
}

/// A comment ends its line in a hole too, and makes no other line end there
/// (rule 10): the `}` stays where the author has it, but behind a comment, or
/// if what the hole holds begins on a line of its own.
#[test]
fn comments_in_holes() {
    statement("<p>\n{a + // b\nc}</p>", "<p>\n  {a + // b\n      c}</p>");
    statement("<p>{a // b\n&& c} d</p>", "<p>{a // b\n      && c} d</p>");
    statement("<p>{a // b\n}</p>", "<p>{a // b\n}</p>");
    statement("<p>{// a\nb}</p>", "<p>{ // a\n    b\n}</p>");
    statement("<p a={b ?? // c\nd} />", "<p\n  a={b ?? // c\n      d}\n/>");
    // What follows the `}` is on the line that the comment left, and no deeper
    // for it: the closers after it stand where the hole began.
    statement(
        "<p>\n{a + // b\nc}{d({ e; f })}</p>",
        "<p>\n  {a + // b\n      c}{d({\n      e\n      f\n  })}</p>",
    );
    // That line is measured with what follows, up to the last column.
    for (width, end) in [(80, " + e"), (81, " +\n  e")] {
        let n = "n".repeat(width);
        statement(
            &format!("<p>{{a // b\n&& {n}}}</p> + e"),
            &format!("<p>{{a // b\n      && {n}}}</p>{end}"),
        );
    }
}

/// What follows a literal of several lines begins at the margin, whatever the
/// level is.
#[test]
fn a_block_after_lines_of_a_literal() {
    let line = "n".repeat(90);
    gives(
        &format!("fn f() {{\nif a {{\nb = \"\n{line}\" + g {{ c; d }} + e\n}}\n}}"),
        &format!(
            "\
fn f() {{
  if a {{
    b = \"
{line}\" + g {{
      c
      d
    }} + e
  }}
}}
"
        ),
    );
}

/// What follows a pair that must be broken is on the line of its closer, and
/// is measured from there: it stays there if the line has room for it, up to
/// the last column.
#[test]
fn what_follows_a_closer() {
    let on_one = |before: &str, closer: &str, after: &str| {
        let last = after.lines().next().map_or(0, str::len);
        let room = 100 - closer.len() - " + ".len() - last;
        for (width, fits) in [(room, true), (room + 1, false)] {
            let n = "n".repeat(width);
            let source = format!("fn f() {{\nif a {{\n{before} + {n}{after}\n}}\n}}");
            let layout = super::check::format(&source);
            let after = after.lines().next().unwrap_or_default();
            let line = format!("\n{closer} + {n}{after}\n");
            assert_eq!(layout.contains(&line), fits, "{width} in\n{layout}");
        }
    };
    on_one("b = c { d; e }", "    }", "");
    on_one("b = c(d => { e; f })", "    })", "");
    on_one("b = c({ // d\ne: 1 })", "    })", "");
    on_one("b = c(d, // e\nf)", "    )", "");
    on_one("b = [d, // e\nf]", "    ]", "");
    on_one("b = (d ?? { e; f })", "    )", "");
    on_one("b = [: // c\n]", "    ]", "");
    on_one("b = c { // d\ne => f }", "    }", "");
    // In a hole the closer stands at the level of the line it opens on.
    on_one("b = <p>{c { d; e }", "    }", "}</p>");
    on_one("b = <p>{c(d => { e; f })", "    })", "}</p>");
    on_one("b = <p>\n{c { d; e }", "      }", "}</p>");
    on_one("b = <p c={d { e; f }", "      }", " || // g\nh} />");
    // Braces with nothing but parameters have a closer of their own too, if a
    // comment broke them.
    statement("a = b { // c\nd => }", "a = b { // c\n  d =>\n}");
    statement("a = b { d =>\n}", "a = b { d => }");
}

/// A line that begins behind a literal is measured from the margin. If a pair
/// or a tag on it is broken its closer begins a line of its own instead, at
/// its level, and what follows must fit there too.
#[test]
fn a_closer_after_lines_of_a_literal() {
    // Nine levels deep, so that a closer stands 18 columns to the right.
    let nest = |source: &str| {
        let (open, close) = ("if a {\n".repeat(8), "}\n".repeat(8));
        super::check::format(&format!("fn f() {{\n{open}{source}\n{close}}}"))
    };
    let deep = " ".repeat(18);
    // The tag is broken, for its first attribute holds two statements.
    for (width, fits) in [(69, true), (70, false)] {
        let n = "n".repeat(width);
        let layout = nest(&format!(
            "b = (<a c={{{{ d; e }}}} f='g\nh' />.{{ i: {n} }}).j"
        ));
        let line = format!("\n{deep}/>.{{ i: {n} }}).j\n");
        assert_eq!(layout.contains(&line), fits, "{layout}");
    }
    // The tag is broken for a line that the attribute in it ends on.
    for (width, fits) in [(77, true), (78, false)] {
        let (n, m) = ("n".repeat(72), "m".repeat(width));
        let layout = nest(&format!(
            "b = <c d={{<e f={{{{ g; h }}}}/> + {n}}} i='j\nk' /> + {m}"
        ));
        let line = format!("\n{deep}/> + {m}\n");
        assert_eq!(layout.contains(&line), fits, "{layout}");
    }
    // A line between two literals begins at the margin too.
    for (width, fits) in [(88, true), (89, false)] {
        let n = "n".repeat(width);
        let layout = nest(&format!("b = <p c=\"d\ne\" f={{{n}}} g='h\ni' />"));
        let line = format!("<p c=\"d\ne\" f={{{n}}} g='h\ni' />\n");
        assert_eq!(layout.contains(&line), fits, "{layout}");
    }
    // What is in the content and whole stays out of it.
    let n = "n".repeat(70);
    for text in [
        "f(m, \"g\nh\")",
        "f + m + \"g\nh\" + a",
        "f(\"g\nh\", a + b)",
        "\"g\nh\" + (a + b)",
    ] {
        let layout = nest(&format!("b = <p c={{<>\n{{{text}}}</>}} i={{{n}}}></p>"));
        let line = format!("\n{deep}b = <p c={{<>\n{deep}    {{{text}}}</>}} i={{{n}}}></p>\n");
        assert!(layout.contains(&line), "{layout}");
    }
    // The author broke the braces.
    for (width, fits) in [(78, true), (79, false)] {
        let n = "n".repeat(width);
        let layout = nest(&format!("b = \"\n\" + c {{\nd }} + {n}"));
        let line = format!("\n{deep}}} + {n}\n");
        assert_eq!(layout.contains(&line), fits, "{layout}");
        // On one line they leave room for more, and get it.
        let layout = nest(&format!("b = \"\n\" + c {{ d }} + {n}"));
        let line = format!("\n\" + c {{ d }} + {n}\n");
        assert!(layout.contains(&line), "{layout}");
    }
    // The author broke braces in a call that begins behind the literal. The call
    // would fit there on one line, but is broken if it does not fit from their
    // closer on.
    for (width, fits) in [(78, true), (79, false)] {
        let n = "n".repeat(width);
        let layout = nest(&format!("f(\"\n\")({{\na: 1 }}, {n})"));
        let line = format!("\n{deep}}}, {n})\n");
        assert_eq!(layout.contains(&line), fits, "{layout}");
        assert_eq!(layout.contains("\n\")(\n"), !fits, "{layout}");
    }
    // A call, or operators, that break for a line in the content of an
    // element, which the tag around it does not measure. The one has its
    // closer, the others their last operand at the beginning of a line.
    let wide = "m".repeat(95);
    for (width, fits) in [(62, true), (63, false)] {
        let n = "n".repeat(width);
        let layout = nest(&format!(
            "b = <p c={{<>\n{{f({wide}, \"g\nh\")}}</>}} i={{{n}}}></p>"
        ));
        let line = format!("\n{deep}    )}}</>}} i={{{n}}}></p>\n");
        assert_eq!(layout.contains(&line), fits, "{layout}");
    }
    for (width, fits) in [(58, true), (59, false)] {
        let n = "n".repeat(width);
        let layout = nest(&format!(
            "b = <p c={{<>\nd - {{<script e={{ {wide} }}>\ng\n</script> - {n}}}</>}} h={{i}}></p>"
        ));
        let line = format!("\n{deep}{}{n}}}</>}} h={{i}}></p>\n", " ".repeat(8));
        assert_eq!(layout.contains(&line), fits, "{layout}");
        assert_eq!(layout.contains(&format!("b = <p\n{deep}  c={{<>")), !fits);
    }
}

#[test]
fn elements() {
    statement("<a/>", "<a />");
    statement("<a  b = \"c\"  d={ e }  f/>", "<a b=\"c\" d={e} f />");
    statement("<br  >", "<br>");
    statement("<b >a</b >", "<b>a</b>");
    statement("<a.B  c >{ d }</a.B  >", "<a.B c>{d}</a.B>");
    statement("<></>", "<></>");
    statement("<img b={c} d={ {e:1} }>", "<img b={c} d={{ e: 1 }}>");
    statement(
        "<img src={order.preview} alt=\"The order as it was when it was placed\" width=\"640\" height=\"640\" loading=\"lazy\">",
        "\
<img
  src={order.preview}
  alt=\"The order as it was when it was placed\"
  width=\"640\"
  height=\"640\"
  loading=\"lazy\"
>",
    );
    statement(
        "<ui.Button kind=\"primary\" on:click={place_the_order} disabled={basket.is_empty()} title=\"Place the order\"/>",
        "\
<ui.Button
  kind=\"primary\"
  on:click={place_the_order}
  disabled={basket.is_empty()}
  title=\"Place the order\"
/>",
    );
    // The line ends in a tag are not its author's to choose.
    statement("<a\nb\n=\n\"c\"\n>\nd</a>", "<a b=\"c\">\n  d</a>");
}

/// The line ends that an element keeps are no reason to break what is around it
/// at places of its own, but one in a hole breaks the pairs that hold it.
#[test]
fn around_lines_that_markup_keeps() {
    stay(&[
        "let a = b ?? <pre>{c +\n d}</pre>\n",
        "let a = b + <textarea>{c\n  ?? d}</textarea>\n",
    ]);
    statement(
        "(x => { <p a={\nn}/> }).b",
        "(\n  x => {\n    <p\n      a={\n        n\n      }\n    />\n  }\n).b",
    );
}

/// Beside a brace of a hole the author's line end stays, before the `}` alone
/// too, and the tag of an attribute that has one is broken. Elsewhere in a hole
/// his line ends are those of any code.
#[test]
fn line_ends_at_the_braces_of_a_hole() {
    statement("<p a={\nb\n}/>", "<p\n  a={\n    b\n  }\n/>");
    statement("<p a={b\n}/>", "<p\n  a={b\n  }\n/>");
    statement("<p a={b(\nc,\n)}/>", "<p a={b(c)} />");
    statement("<p>{\na\n}</p>", "<p>{\n    a\n}</p>");
    statement("<p>{a\n}</p>", "<p>{a\n}</p>");
    statement("<p>\n{a\n}\n</p>", "<p>\n  {a\n  }\n</p>");
    statement("<p>\n{a(\nb,\n)}\n</p>", "<p>\n  {a(b)}\n</p>");
    // One after the `{` puts the `}` on a line of its own as well.
    statement("<p>{\na}</p>", "<p>{\n    a\n}</p>");
    // What breaks the braces of a body in the hole is not beside its own.
    statement("<p>{if a {\nb\n}}</p>", "<p>{if a {\n      b\n}}</p>");
    statement("<p>{if a {\nb\n}\n}</p>", "<p>{if a {\n      b\n}\n}</p>");
}

#[test]
fn content() {
    statement(
        "<p>\n\n\na  \n\t b\n\n\n</p>",
        "<p>\n\n\n  a\n  b\n\n\n</p>",
    );
    statement(
        "<p>a  b <b> c </b> {d} e</p>",
        "<p>a  b <b> c </b> {d} e</p>",
    );
    statement(
        "<p>\n\n<b/>\n\n\n\n<b/>\n\n</p>",
        "<p>\n  <b />\n\n  <b />\n</p>",
    );
    statement(
        "<p>\n<b>\n<i>a</i>\n</b>\n</p>",
        "<p>\n  <b>\n    <i>a</i>\n  </b>\n</p>",
    );
    statement("<p><b>\na\n</b></p>", "<p><b>\n    a\n</b></p>");
    gives(
        "let a = <p>\n<!--  a\n b  -->\n</p>",
        "let a = <p>\n  <!--  a\n b  -->\n</p>\n",
    );
    statement(
        "<p>\n{for a in b {\n<i>{a}</i>\n}}\n</p>",
        "\
<p>
  {for a in b {
      <i>{a}</i>
  }}
</p>",
    );
    statement("<p>\n{\na\n}\n</p>", "<p>\n  {\n    a\n  }\n</p>");
    // The text after a hole or a tag is its author's, and nothing before it
    // is broken to make room for it.
    let text = "b ".repeat(50);
    statement(
        &format!("<p><i f={{g}} h/>{{c(d, e)}} {text}</p>"),
        &format!("<p><i f={{g}} h />{{c(d, e)}} {text}</p>"),
    );
    statement(
        &format!("<p><i f={{g}} h/>{{c(d, e)}} {text}\nb</p>"),
        &format!("<p><i f={{g}} h />{{c(d, e)}} {}\n  b</p>", text.trim_end()),
    );
    // So are the content of a `pre`, a raw text and a comment.
    for tag in ["pre", "textarea", "script", "style"] {
        let element = format!("<{tag} b=\"c\" d={{e(f, g)}}>{text}</{tag}>");
        statement(&element, &element);
    }
    let comment = format!("<p>{{c(d, e)}}<i f={{g}} h /><!-- {text}--></p>");
    statement(&comment, &comment);
}

#[test]
fn what_is_broken_in_an_element() {
    // What is broken in a hole or an element moves no closer after it: that
    // stands no deeper than the line that the author began.
    for (width, b) in [(80, " b"), (95, "\n      b")] {
        let n = "n".repeat(width);
        statement(
            &format!("<p>\n{{{n} + b}}{{c({{ d; e }})}}</p>"),
            &format!("<p>\n  {{{n} +{b}}}{{c({{\n      d\n      e\n  }})}}</p>"),
        );
    }
    statement(
        "<p>\na</p>(<p>{b({ c; d })}</p>)",
        "<p>\n  a</p>(<p>{b({\n      c\n      d\n})}</p>)",
    );
    // What is around the three elements is whole up to the last column, though
    // the last line would not fit in broken parentheses.
    let last =
        |n: &str| format!("</i>) ?? (c() {{ (match {n} {{ d => e }}) }} * f))}}</i>) * g)}}</i>)");
    let first = "let a = b(<i>{((<i>{((<i>\n";
    let n = "n".repeat(40);
    let whole = format!("{first}{}\n", last(&n));
    gives(&whole, &whole);
    let wide = super::check::format(&format!("{first}{}", last(&format!("{n}n"))));
    assert!(wide.starts_with("let a = b(\n  <i>"), "{wide}");
    // Nine levels deep, as above.
    let nest = |source: &str| {
        let (open, close) = ("if a {\n".repeat(8), "}\n".repeat(8));
        super::check::format(&format!("fn f() {{\n{open}{source}\n{close}}}"))
    };
    let deep = " ".repeat(18);
    // The last operand of what is broken in a hole begins a line, which what
    // follows the element is on.
    let n = "n".repeat(86);
    for (width, fits) in [(64, true), (65, false)] {
        let m = "m".repeat(width);
        let layout = nest(&format!("<p>\n{{{n} == b {{ c; d }} ?? e}}</p> + {m}"));
        let line = format!("\n{deep}      ?? e}}</p> + {m}\n");
        assert_eq!(layout.contains(&line), fits, "{layout}");
    }
    // A call in the content does not fit a level deeper than it is. So the tag
    // around it is broken only if it does not fit where it is.
    for (width, fits) in [(69, true), (70, false)] {
        let (n, m) = ("n".repeat(66), "m".repeat(width));
        let layout = nest(&format!(
            "b = [<p c={{<>\n{{f({m}, \"g\nh\")}}</>}} i={{{n}}}></p>, {n}]"
        ));
        let line = format!("\n{deep}      {{f({m}, \"g\nh\")}}</>}} i={{{n}}}></p>,\n");
        assert_eq!(layout.contains(&line), fits, "{layout}");
        assert_eq!(layout.contains("<p\n"), !fits, "{layout}");
    }
    // The first tag is broken, so the second begins further to the right than
    // behind the literal in the first, and may not fit.
    let wide = "n".repeat(75);
    for (n, m, fits) in [(62, 69, true), (63, 68, true), (63, 69, false)] {
        let (n, m) = ("n".repeat(n), "m".repeat(m));
        let layout = nest(&format!(
            "<p>\n<b c={{{wide} + \"d\ne\"}} />{{f}}<b g={{{n}}} h={{\"i\nj\"}} />{{k}}</p> + {m}"
        ));
        assert_eq!(layout.contains(&format!("</p> + {m}\n")), fits, "{layout}");
    }
    // The call stays closed around the parentheses, so its line begins with
    // two closers.
    for (width, fits) in [(73, true), (74, false)] {
        let n = "n".repeat(width);
        let layout = nest(&format!("b = f((a ?? c {{ d; e }} ?? \"g\n\")).h() + {n}"));
        let line = format!("\n{deep})).h() + {n}\n");
        assert_eq!(layout.contains(&line), fits, "{layout}");
    }
    // The author broke the braces, so a line begins with their closer, where the
    // chain begins behind the literal.
    for (width, fits) in [(68, true), (69, false)] {
        let m = "m".repeat(width);
        let layout = nest(&format!("<p>{{\"g\n\"}}{{f({{\nd }}).b().{m}()}}</p>"));
        let line = format!("\n{deep}}}).b().{m}()}}</p>\n");
        assert_eq!(layout.contains(&line), fits, "{layout}");
    }
    // The second tag begins behind the last member of a chain that is broken,
    // and does not fit there.
    let (k, v) = ("k".repeat(79), "v".repeat(29));
    for (width, fits) in [(71, true), (72, false)] {
        let n = "n".repeat(width);
        let layout = nest(&format!(
            "<p>\n{{f({k}, \"\nh\").{v}}}<b c={{{v}w}} d={{[e, \"\nh\"]}}/></p> + {n}"
        ));
        let line = format!("\n{deep}  /></p> + {n}\n");
        assert_eq!(layout.contains(&line), fits, "{layout}");
    }
    // It cannot stay closed after a line, and has lines of its own then.
    let (n, m) = ("n".repeat(29), "m".repeat(34));
    let layout = nest(&format!(
        "f((\"\nh\"), g(x => {{ ({n}).b().{m}() }}) {{ \"g\n\" }}) + a"
    ));
    assert!(layout.contains(&format!("\n{deep}) + a\n")), "{layout}");
}

#[test]
fn a_line_has_the_width_that_it_is_printed_with() {
    // A statement so many levels deep.
    let nest = |levels: usize, source: &str| {
        let (open, close) = ("if a {\n".repeat(levels - 1), "}\n".repeat(levels - 1));
        super::check::format(&format!("fn f() {{\n{open}{source}\n{close}}}"))
    };
    let (k, l, v) = ("k".repeat(90), "l".repeat(75), "v".repeat(66));
    // Each is on one line with what follows it if that ends at column 100, and
    // breaks before it is any wider.
    let cases = [
        // The call stays closed around the parentheses.
        (
            format!("<p>\n{{f(({k} + \"g\nh\"))}}</p>"),
            "    ))}</p>",
            70,
        ),
        // The last operand is a level deeper, and so is what is broken in it.
        (
            format!("<p>\n{{{k} ?? ({l} && \"g\nh\")}}</p>"),
            "        )}</p>",
            67,
        ),
        (
            format!("<p>\n{{{k} || b % {{ c; d }}() && e}}</p>"),
            "        }() && e}</p>",
            60,
        ),
        // What is after a hole stands no deeper than the line it began on.
        (
            "<p>\n{a + // c\nb}{c({ d; e })}</p>".to_owned(),
            "    })}</p>",
            70,
        ),
        // Nor deeper than the entry, where operators that ended before the hole
        // are broken.
        (
            format!("{v} % a catch b => <p>{{f({{ d; e }})}}</p>"),
            "  })}</p>",
            72,
        ),
        (
            "a % // c\nb catch b => <p>{f({ d; e })}</p>".to_owned(),
            "  })}</p>",
            72,
        ),
        // The line of the closer is that deep, and not less, where what is
        // before it begins at the margin.
        (
            format!("<p>{{f(<p>\n</p>, {v} + \"{}\nh\")}}</p>", &v[..10]),
            "  )}</p>",
            73,
        ),
        // The tag does not fit where it begins a line.
        (
            format!("<p>{{[<p><p><p>\n<p v={{{v}}} a='\nh'/></p></p></p>]}}</p>"),
            "            /></p></p></p>]}</p>",
            49,
        ),
    ];
    for (source, end, most) in cases {
        for (width, fits) in [(most, true), (most + 1, false)] {
            let n = "n".repeat(width);
            let layout = nest(9, &format!("{source} + {n}"));
            let line = format!("\n{}{end} + {n}\n", " ".repeat(16));
            assert_eq!(layout.contains(&line), fits, "{layout}");
        }
    }
    // These fit, and are not broken for a line that is never printed.
    let (k, n) = ("k".repeat(85), "n".repeat(52));
    for (levels, source, line) in [
        (1, format!("f({k}, \"g\n\" + c {{ d; e }}).j"), "  ).j"),
        (
            1,
            format!("f({{ d; e }}, \"g\n\") - {{ {k}kkkk + \"\nh\" }}"),
            "  ) - {",
        ),
        (
            1,
            format!("f({{\nd }}, \"g\n\") - {{ {k}kkkk + \"\nh\" }}"),
            "\") - {",
        ),
        (
            11,
            format!("f((\"g\n\" + c {{ d; e }}), {v}kkkk + \"g\n\").j"),
            "                      ).j",
        ),
        (
            11,
            format!("<p>\n{{[f({v}kk, \"g\n\")]}}</p> + {n}"),
            &format!("\")]}}</p> + {n}"),
        ),
        (
            3,
            format!("<p a=\"\nh\"/> + <p a={{{v}{v}}}>\ntt</p>").replacen(&v, "vvvvvvv", 1),
            "h\" /> + <p a={vvvvvvvV}>",
        ),
        (
            9,
            "<p a={f(\"g\n\").b.mmmmmmmmmmmmmmmmmmm()} b={f(a, c { d; e })}/> + nnnnnnnnnnnnnnnnnn"
                .to_owned(),
            "                  /> + nnnnnnnnnnnnnnnnnn",
        ),
        (
            9,
            "<p a={f(\"g\n\").b.mmmmmmmmmmmmmmmmmmm()} b={f(a, c {\nd })}/> + nnnnnnnnnnnnnnnnnn"
                .to_owned(),
            "                  })} /> + nnnnnnnnnnnnnnnnnn",
        ),
    ] {
        let layout = nest(levels, &source);
        let line = format!("\n{line}\n").replace('V', &v);
        assert!(layout.contains(&line), "{layout}");
    }
    // A pair that is broken for its width only is one that its author broke
    // the second time, which `check` looks at.
    let n = "n".repeat(29);
    nest(
        7,
        &format!(
            "(({{\nd }} && \"\nh\") ?? g(x => {{ <p a={{{n}}} b={{x.y().z()}} c={{f(a, b)}}/> }}))"
        ),
    );
}

/// `text` with each letter that a number of two digits follows written so many
/// times.
fn spelled(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
        let (before, after) = rest.split_at(at);
        let (count, after) = after.split_at(2);
        out.push_str(before);
        let letter = &before[at - 1..];
        out.push_str(&letter.repeat(count.parse::<usize>().expect("two digits") - 1));
        rest = after;
    }
    out + rest
}

#[test]
fn lines_behind_literals_of_several_lines() {
    // The levels, a statement so deep, and what is before the name for which
    // `#` stands on its line: that is how it ends if the name has so many
    // letters, and with one more a line ends before the name.
    let cases = [
        // What its author broke counts as one line: `h").b`… is 100 wide then.
        (
            2,
            "f(f(\"g\nh\").b.m31(), g(x => { c {\nd } })).j(#)",
            ").j(",
            35,
        ),
        (6, "f((\"g\n\"), [c {\nd }]).j(#)", "}]).j(", 81),
        (
            5,
            "<p a={{\nd }} a=\"g\n\">{c {\nd }}</p> + #",
            "}}</p> + ",
            81,
        ),
        (
            7,
            "f(f(\"g\n\", {\nd }) && f(c {\nd }).b().#())",
            "}).b().",
            62,
        ),
        (
            2,
            "((f({\nd }, \"g\nh\")).b().m24()).b().mm().j(#)",
            ").b().mm().j(",
            51,
        ),
        (
            1,
            "<p a=\"\nh\" b={{\nd }} /> && (\"g\n\" ?? {\nd }) + #",
            ") + ",
            86,
        ),
        (
            1,
            "(<p>{(\"g\nh\" * c {\nd })}</p> ?? <p/>) + #",
            ")}</p> ?? <p />) + ",
            69,
        ),
        (
            9,
            "<p a={f(\"g\n\").b.m19()} b={f(a, x.y().z(), c {\nd })}/> + #",
            "/> + ",
            38,
        ),
        (9, "[[\"g\nh\"], f(c {\nd }).b().#()]", "}).b().", 72),
        (
            1,
            "({ f((a + \"g\n\" * f(f(a, b), a, c {\nd }))).b().#() })",
            ")).b().",
            65,
        ),
        (
            2,
            "(k86 - (<p a=\"\nh\"><p a=\"g\nh\"/>{c {\nd }}{f(a, b)}</p>).b().m25().b().#())",
            "}}{f(a, b)}</p>).b().m25().b().",
            33,
        ),
        (
            10,
            "<p>\n<p a=\"g\n\"/>{(a && x.ya.z() && c {\nd })}</p> + #",
            ")}</p> + ",
            61,
        ),
        (
            1,
            "f(<p>{f(\"\nh\", {\nd })}</p>, <p a={<p v46/>}/>).j(#)",
            "} />).j(",
            16,
        ),
        (1, "[{\nd }, \"g\nh\"].m45().j(#)", "].m45().j(", 45),
        (
            2,
            "f((\"g\n\" && c {\nd })).ba.m33() + #",
            ")).ba.m33() + ",
            44,
        ),
        (
            9,
            "f(f((\"g\n\" && c {\nd }), f(n17, n19))).j(#)",
            ")).j(",
            31,
        ),
        // Here the parentheses are broken, and so are all operators around.
        (
            1,
            "<p>{(\"s05\nt33\" + f(k59, \"\nh\"))}a()</p> + #",
            ")}a()</p> + ",
            85,
        ),
        // The line itself is 99 or 100 wide.
        (
            11,
            "<p>\n{[f(f(k63, \"\nh\"), g(x => { c {\nd } }))]}</p> + #",
            "]}</p> + ",
            64,
        ),
        (
            11,
            "<p>{\"g\n\"}<p a={v67} b='g\nu07'/></p> + #",
            "' /></p> + ",
            82,
        ),
        (11, "<p>\n{[f(k68, \"g\n\")]}</p> + #", "\")]}</p> + ", 89),
        (
            11,
            "f((<p>{<p><p>\n\na</p><p>\n</p></p>}</p>).b().m34(), <p/>) + #",
            "<p />) + ",
            12,
        ),
        (2, "[<p><p>\na</p>{{ d; e }}</p>, # + a]", "}}</p>, ", 83),
        (
            8,
            "<p>{({\nd } ?? f(k52, \"g\nh\"))}</p> + #",
            ")}</p> + ",
            88,
        ),
        (
            3,
            "<p a=\"\nh\"/> + <p a={#}>\ntt</p>",
            "h\" /> + <p a={",
            84,
        ),
        (
            1,
            "f(<p>{(\"g\n\")}</p>, f(#, \"g\nh\"))",
            "\")}</p>, f(",
            85,
        ),
        (
            7,
            "(<p><p>{\"g\nh\"(k78, \"g\nh\")}</p>a={<p a={#}/>}</p> ?? k29 + \"g\n\").j",
            "(<p><p>{\"g\nh\"(k78, \"g\nh\")}</p>a={<p a={",
            36,
        ),
        // The parentheses are broken only if the second tag must be.
        (
            5,
            "(<p>\n{\"g\nh\"}<p a={#} b={\"\nh\"}/></p> + n75 + \"g\nh\")",
            "(<p>\n            {\"g\nh\"}<p a={",
            74,
        ),
        // Whether the second tag would be broken in broken parentheses says
        // nothing of the list around them.
        (
            14,
            "[((a + \"g\nh\") - <p a={n55} b={\"\nh\"}/>), #]",
            "\"} />), ",
            90,
        ),
    ];
    for (levels, source, before, most) in cases {
        let (open, close) = ("if a {\n".repeat(levels - 1), "}\n".repeat(levels - 1));
        let source = spelled(source);
        for (width, fits) in [(most, true), (most + 1, false)] {
            let name = "z".repeat(width);
            let statement = source.replace('#', &name);
            let layout = super::check::format(&format!("fn f() {{\n{open}{statement}\n{close}}}"));
            assert_eq!(
                layout.contains(&format!("{}{name}", spelled(before))),
                fits,
                "{layout}"
            );
        }
    }
}

/// What is broken in a tag before it changes neither what a call does with its
/// last argument nor what is measured behind the tag.
#[test]
fn what_follows_a_broken_tag() {
    // The call in the attribute stays closed around its argument too.
    for (width, fits) in [(41, true), (42, false)] {
        let element = spelled(&format!("<p b=\"\nt43\" c={{n{width}}} />"));
        let list = if fits {
            format!("[{element}, d]")
        } else {
            format!("[\n    {element},\n    d,\n  ]")
        };
        gives(
            &format!("fn f() {{\nf(<p a={{g({{\nd }})}}/>, [{element}, d]) + a\n}}"),
            &format!(
                "\
fn f() {{
  f(<p a={{g({{
      d,
  }})}} />, {list}) +
    a
}}
"
            ),
        );
    }
    // The line of the closer of the start tag is 100 wide, or 101; whether
    // the author broke the block on it does not count.
    for (width, first) in [
        (54, "\n                  (<p\n"),
        (55, "\n                  (\n"),
    ] {
        for body in ["{ b.c().m#() }", "{\nb.c().m#() }"] {
            let body = body.replace('#', &width.to_string());
            let element = format!("<p a='g\nu44' v=\"s52\nt\">{{g(x => {body})}}</p>");
            let (open, close) = ("if a {\n".repeat(8), "}\n".repeat(8));
            let layout = format(&spelled(&format!(
                "fn f() {{\n{open}({element})\n{close}}}"
            )));
            assert!(layout.contains(first), "{layout}");
        }
    }
    // A pair that is broken for sure hides no line that is too wide in it: it
    // is so however the author wrote the arm on that line.
    for body in ["{ .b => f(a).b().m49() }", "{\n.b => f(a).b().m49()\n}"] {
        let element = "<p a=\"g\n\" b={{\nd }}/>";
        let (open, close) = ("if a {\n".repeat(8), "}\n".repeat(8));
        let layout = format(&spelled(&format!(
            "fn f() {{\n{open}(a - (({element} catch {body})))\n{close}}}"
        )));
        assert!(layout.contains(" a -\n"), "{layout}");
    }
}

/// In a hole that opens in the middle of a line, a closing token stands less
/// deep than what the hole holds. Behind a literal that decides whether a line
/// fits: a call and operators that do are not broken for one that is never
/// printed, which would leave the braces in them broken as if by their author.
#[test]
fn closers_in_a_hole_behind_a_literal() {
    let program = |levels: usize, lines: &[&str]| {
        let mut text = String::from("fn f() {\n");
        for (tag, depth) in [("<a>", 1), ("</a>", levels)] {
            if tag == "</a>" {
                for line in lines {
                    text.push_str(line);
                    text.push('\n');
                }
            }
            for i in 0..levels {
                let level = if depth == 1 { 1 + i } else { levels - i };
                text.push_str(&"  ".repeat(level));
                text.push_str(tag);
                text.push('\n');
            }
        }
        text + "}\n"
    };
    // Operators, up to the full line behind the closer of the first braces.
    let source = program(3, &["<p>{f(\"x\ny\", {\na: 1 } ?? { b: # }) ?? z}</p>"]);
    up_to(
        76,
        &source,
        &program(
            3,
            &[
                "        <p>{f(\"x\ny\", {",
                "              a: 1",
                "        } ?? { b: # })",
                "              ?? z}</p>",
            ],
        ),
        &program(
            3,
            &[
                "        <p>{f(",
                "              \"x\ny\",",
                "              {",
                "                a: 1",
                "              }",
                "                ?? {",
                "                  b: #",
                "                },",
                "        )",
                "              ?? z}</p>",
            ],
        ),
    );
    // A call that ends with the second.
    let source = program(5, &["<p>{f(\"x\ny\", h({\na: 1 }, { b: # })) ?? z}</p>"]);
    up_to(
        75,
        &source,
        &program(
            5,
            &[
                "            <p>{f(\"x\ny\", h({",
                "                  a: 1",
                "            }, { b: # }))",
                "                  ?? z}</p>",
            ],
        ),
        &program(
            5,
            &[
                "            <p>{f(",
                "                  \"x\ny\",",
                "                  h({",
                "                    a: 1",
                "                  }, {",
                "                    b: #",
                "                  }),",
                "            )",
                "                  ?? z}</p>",
            ],
        ),
    );
}
