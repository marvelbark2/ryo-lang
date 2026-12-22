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
    gives("on a . Paid(e){f}", "on a.Paid(e) { f }\n");
    gives("on Paid(e)with{a}{f}", "on Paid(e) with { a } { f }\n");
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
}

#[test]
fn projections() {
    statement("a.{b,c:d,e.{f},...G,}", "a.{ b, c: d, e.{ f }, ...G }");
    statement("a.{\nb, c }", "a.{\n  b\n  c\n}");
    statement("a.{ b.c(d), e }", "a.{ b.c(d), e }");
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
    // Without its `;` the function would be the block's parameters.
    statement("a { ; x => b }", "a { ; x => b }");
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
}

#[test]
fn matches() {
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
    // A line that begins with `.` would begin an arm (§2.9 clause 3), so what
    // stands directly in an arm is broken inside its brackets only.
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

#[test]
fn a_name_alone_in_braces() {
    // Whether braces hold a block or a record is decided by what they begin
    // with (§3.9(1)), so what stands after a first name stays: a `,` in a
    // record, a `;` in a block.
    statement("let a = {b,}", "let a = { b, }");
    statement("let a = {b;}", "let a = { b; }");
    statement("let a = {b}", "let a = { b }");
    statement("let a = {;}", "let a = { ; }");
    statement("let a = {\nb,c,d:1}", "let a = {\n  b,\n  c\n  d: 1\n}");
    statement("let a = {\nb;c}", "let a = {\n  b\n  c\n}");
    // Where only one of them can stand nothing does.
    gives(
        "get \"/\" with { a, } { b; }",
        "get \"/\" with { a } { b }\n",
    );
    gives(
        "get \"/\" with {\na,b } {}",
        "get \"/\" with {\n  a\n  b\n} {}\n",
    );
}

#[test]
fn separators_that_stay() {
    // The next line would continue the last, or the last is unfinished
    // (§2.9 clauses 2 and 3).
    statement(
        "let a = {\nin:1,else:b,c:d.in,e:1}",
        "let a = {\n  in: 1,\n  else: b\n  c: d.in,\n  e: 1\n}",
    );
    statement("a.in;b", "a.in;\nb");
    statement("a;.b", "a;\n.b");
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
    statement("let a = // a\n1", "let a = // a\n  1");
    statement("let a = b + // b\nc", "let a = b + // b\n  c");
    statement("a.b() // b\n// c\n.c()", "a.b() // b\n  // c\n  .c()");
    statement("if a { b } // b\nelse { c }", "if a { b } // b\nelse { c }");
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
}
