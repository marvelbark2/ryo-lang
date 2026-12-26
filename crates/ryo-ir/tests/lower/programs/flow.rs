//! Branches, loops, patterns, and the ways out of them.

use super::{Case, case, fails, run};

pub const CASES: &[Case] = &[
    case(
        "branches",
        r#"fn sign(n: int) -> str {
  if n < 0 { "minus" } else if n == 0 { "zero" } else { "plus" }
}

fn half(n: int) -> int? { if n % 2 == 0 { int(n / 2) } }

fn both(a: bool, b: bool, c: bool) -> int {
  if a && b || !(c && a) { 1 } else { 2 }
}

fn as_value(a: bool, b: bool, c: bool) -> bool { a && b || !(c && a) }

fn or_else(a: int?, b: int?, c: int) -> int { a ?? b ?? c }

fn unused(n: int) -> int {
  if n > 1 { n + 1 } else { "text" }
  if n > 1 { n }
  n
}
"#,
        &[
            run("sign(-3)", "str", "minus"),
            run("sign(0)", "str", "zero"),
            run("sign(8)", "str", "plus"),
            run("half(8)", "int?", "4"),
            run("half(7)", "int?", "null"),
            run("both(true, true, true)", "int", "1"),
            run("both(true, false, true)", "int", "2"),
            run("both(true, false, false)", "int", "1"),
            run("as_value(true, false, true)", "bool", "false"),
            run("as_value(false, true, true)", "bool", "true"),
            run("or_else(null, null, 3)", "int", "3"),
            run("or_else(null, 2, 3)", "int", "2"),
            run("or_else(1, 2, 3)", "int", "1"),
            run("unused(5)", "int", "5"),
        ],
    ),
    case(
        "safe_access",
        r#"type Owner { name: str, nick?: str, friend: str? }

fn name(owner: Owner?) -> str? { owner?.name }

fn nick(owner: Owner?) -> str { owner?.nick ?? "nobody" }

fn both(owner: Owner?) -> int? { owner?.name.len() }
"#,
        &[
            run("name(null)", "str?", "null"),
            run("name({ name: \"Ann\", friend: null })", "str?", "Ann"),
            run("nick(null)", "str", "nobody"),
            run("nick({ name: \"Ann\", friend: null })", "str", "nobody"),
            run(
                "nick({ name: \"Ann\", nick: \"A\", friend: null })",
                "str",
                "A",
            ),
            run("both({ name: \"Ann\", friend: null })", "int?", "3"),
            run("both(null)", "int?", "null"),
        ],
    ),
    case(
        "loops",
        r#"fn counted(n: int) -> int {
  var i = 0
  var sum = 0
  while i < n {
    i += 1
    if i % 2 == 0 { continue }
    if i > 7 { break }
    sum += i
  }
  sum
}

fn ranges(a: int, b: int) -> int {
  var sum = 0
  for i in a..b { sum = sum * 10 + i }
  for i in a..<b { sum = sum * 10 + i }
  sum
}

fn listed(names: [str]) -> str {
  var out = ""
  for name in names { out += name + ";" }
  for i, name in names { out += "{i}{name};" }
  out
}

fn mapped(ages: map<str, int>) -> str {
  var out = ""
  for name, age in ages { out += "{name}{age};" }
  out
}

fn nested(n: int) -> int {
  var count = 0
  for i in 1..n {
    for j in 1..n {
      if j > i { break }
      if (i + j) % 2 == 0 { continue }
      count += 1
    }
  }
  count
}

fn kept(xs: [int]) -> int {
  var ys = xs
  var sum = 0
  for y in ys {
    ys = [100]
    sum += y
  }
  sum + ys[0]
}
"#,
        &[
            run("counted(4)", "int", "4"),
            run("counted(100)", "int", "16"),
            run("ranges(1, 3)", "int", "12312"),
            run("ranges(3, 1)", "int", "0"),
            run("ranges(2, 2)", "int", "2"),
            run(
                "ranges(9223372036854775806, 9223372036854775806) == 0",
                "bool",
                "false",
            ),
            run("listed([\"a\", \"b\"])", "str", "a;b;0a;1b;"),
            run("listed([])", "str", ""),
            run("mapped([\"b\": 2, \"a\": 1])", "str", "a1;b2;"),
            run("nested(4)", "int", "4"),
            run("kept([1, 2, 3])", "int", "106"),
        ],
    ),
    case(
        "ways_out",
        r#"fn from_operand(names: [str], n: int) -> str {
  var out = ""
  for name in names {
    out = out + name + "{name}{if n == 1 { break } else { name }}" + {
      if n == 2 { continue }
      if n == 3 { return out + "!" }
      ";"
    }
  }
  out
}

fn from_list(n: int) -> [str] {
  ["a{n}", "b{n}", if n > 2 { return [] } else { "c{n}" }, "d{n}"]
}

fn first(names: [str]) -> str? {
  for name in names {
    let long = name + name
    if long.len() > 2 { return long }
  }
  null
}

fn after(n: int) -> int {
  if n > 0 { return n }
  return -n
}

type Span { low: int, high: int require low <= high else "low above high" }

fn past_a_checked_one(n: int) -> int {
  var span: Span = { low: n, high: n + 1 }
  if n > 2 { return 0 }
  span.high
}
"#,
        &[
            run("past_a_checked_one(1)", "int", "2"),
            run("past_a_checked_one(3)", "int", "0"),
            run("from_operand([\"a\", \"b\"], 0)", "str", "aaa;bbb;"),
            run("from_operand([\"a\", \"b\"], 1)", "str", ""),
            run("from_operand([\"a\", \"b\"], 2)", "str", ""),
            run("from_operand([\"a\", \"b\"], 3)", "str", "!"),
            run("from_list(1)[3]", "str", "d1"),
            run("from_list(3).len()", "int", "0"),
            run("first([\"a\", \"bc\", \"de\"])", "str?", "bcbc"),
            run("first([])", "str?", "null"),
            run("after(3)", "int", "3"),
            run("after(-3)", "int", "3"),
        ],
    ),
    case(
        "match_cases",
        r#"enum Shape { dot, circle(radius: int), box(wide: int, high: int, name?: str), owned(shape: Shape, by: str?) }

fn area(shape: Shape) -> int {
  match shape {
    .dot => 0
    .circle(radius: r) if r > 100 => -1
    .circle(radius) => 3 * radius * radius
    .box(wide: 1, high) => high
    .box(wide, high, name: "none") => wide - high
    .box(wide, high) => wide * high
    .owned(shape: .circle(radius)) => radius
    .owned(by: null) => 1
    .owned(by) => by!.len()
  }
}

fn is_round(shape: Shape) -> bool { shape is .circle || shape is .owned(shape: .circle) }

fn wide(shape: Shape) -> int {
  if shape is .box(wide) && wide > 2 { wide } else { 0 }
}

fn either(shape: Shape) -> int {
  match shape {
    .circle(radius: n) | .box(wide: n) if n > 2 => n
    .owned(shape: .circle(radius: n) | .box(high: n)) => n
    _ => 0
  }
}
"#,
        &[
            run("area(.dot)", "int", "0"),
            run("area(.circle(101))", "int", "-1"),
            run("area(.circle(2))", "int", "12"),
            run("area(.box(1, 9))", "int", "9"),
            run("area(.box(2, 9))", "int", "18"),
            run("area(.box(2, 9, \"none\"))", "int", "-7"),
            run("area(.box(2, 9, \"some\"))", "int", "18"),
            run("area(.owned(.circle(5), null))", "int", "5"),
            run("area(.owned(.dot, null))", "int", "1"),
            run("area(.owned(.dot, \"Ann\"))", "int", "3"),
            run("is_round(.dot)", "bool", "false"),
            run("is_round(.circle(1))", "bool", "true"),
            run("is_round(.owned(.circle(1), null))", "bool", "true"),
            run("is_round(.owned(.dot, null))", "bool", "false"),
            run("wide(.box(3, 1))", "int", "3"),
            run("wide(.box(2, 1))", "int", "0"),
            run("wide(.dot)", "int", "0"),
            run("either(.circle(3))", "int", "3"),
            run("either(.circle(2))", "int", "0"),
            run("either(.box(4, 1))", "int", "4"),
            run("either(.owned(.box(4, 9), null))", "int", "9"),
            run("either(.owned(.dot, null))", "int", "0"),
        ],
    ),
    case(
        "match_values",
        r#"type Entry { key: str, value?: int, more: [int] }

fn number(n: int) -> str {
  match n {
    0 => "none"
    -1 | 1 => "one"
    2..9 => "few"
    10..<20 => "some"
    m if m < 0 => "less"
    _ => "many"
  }
}

fn price(d: decimal) -> int {
  match d {
    0.5 => 1
    1..<2 => 2
    _ => 3
  }
}

fn text(s: str?) -> int {
  match s {
    null => 0
    "a" => 1
    "b" | "c" => 2
    other => other!.len()
  }
}

fn listed(xs: [int]) -> int {
  match xs {
    [] => 0
    [x] => x
    [1, y] => y
    [x, 2, ...] => -x
    [x, ...rest] => x * 100 + rest.len()
  }
}

fn entry(e: Entry) -> str {
  match e {
    { key: "a", value } => "a{value}"
    { value: 1..3 } => "few"
    { more: [_, last] } => "last {last}"
    { key } => key
  }
}

fn flag(b: bool) -> int { match b { true => 1, false => 0 } }

fn maybe(s: str?) -> bool { s is null }

fn is_few(n: int) -> bool { n is 2..4 | 7 }

fn from_before(n: int) -> int {
  var x = n
  match x {
    0 => 0
    1 if { x = 2 n > 5 } => 1
    2 => 2
    before => before * 10 + x
  }
}
"#,
        &[
            run("from_before(1)", "int", "12"),
            run("from_before(3)", "int", "33"),
            run("number(0)", "str", "none"),
            run("number(-1)", "str", "one"),
            run("number(1)", "str", "one"),
            run("number(9)", "str", "few"),
            run("number(10)", "str", "some"),
            run("number(19)", "str", "some"),
            run("number(20)", "str", "many"),
            run("number(-5)", "str", "less"),
            run("price(0.5)", "int", "1"),
            run("price(1.99)", "int", "2"),
            run("price(2)", "int", "3"),
            run("text(null)", "int", "0"),
            run("text(\"a\")", "int", "1"),
            run("text(\"c\")", "int", "2"),
            run("text(\"long\")", "int", "4"),
            run("listed([])", "int", "0"),
            run("listed([5])", "int", "5"),
            run("listed([1, 8])", "int", "8"),
            run("listed([3, 2])", "int", "-3"),
            run("listed([3, 2, 4])", "int", "-3"),
            run("listed([3, 4, 4])", "int", "302"),
            run("entry({ key: \"a\", value: 9, more: [] })", "str", "a9"),
            run("entry({ key: \"a\", more: [] })", "str", "a"),
            run("entry({ key: \"b\", value: 3, more: [] })", "str", "few"),
            run("entry({ key: \"b\", more: [1, 2] })", "str", "last 2"),
            run("flag(true)", "int", "1"),
            run("maybe(null)", "bool", "true"),
            run("maybe(\"\")", "bool", "false"),
            run("is_few(7)", "bool", "true"),
            run("is_few(5)", "bool", "false"),
        ],
    ),
    case(
        "take_apart",
        r#"type Berth { name: str, depth: int, note?: str }

fn taken(berth: Berth) -> str {
  let { name, depth: d, note } = berth
  "{name}{d}{note ?? "-"}"
}

fn pair(xs: [int]) -> int {
  let [a, b] = xs
  a * 10 + b
}

fn most(names: [str]) -> int {
  let [first, ...others] = names
  first.len() * 10 + others.len()
}
"#,
        &[
            run("taken({ name: \"a\", depth: 2 })", "str", "a2-"),
            run(
                "taken({ name: \"a\", depth: 2, note: \"n\" })",
                "str",
                "a2n",
            ),
            run("pair([1, 2])", "int", "12"),
            fails("pair([1, 2, 3])", "int", "fault index", &["pair:8:6"]),
            fails("pair([1])", "int", "fault index", &["pair:8:6"]),
            run("most([\"ab\", \"c\", \"d\"])", "int", "22"),
            fails("most([])", "int", "fault index", &["most:13:6"]),
        ],
    ),
    case(
        "membership",
        r#"fn has(xs: [str], x: str) -> bool { x in xs }

fn has_key(ages: map<str, int>, name: str) -> bool { name in ages }

fn between(n: int, low: int, high: int) -> bool { n in low..high }

fn below(n: decimal, high: decimal) -> bool { n in 0..<high }

fn has_number(xs: [int], x: decimal) -> bool { x in xs }

fn has_maybe(xs: [str], x: str?) -> bool { x in xs }

fn chosen(n: int) -> str { if n in [1, 3, 5] { "odd" } else { "other" } }
"#,
        &[
            run("has([\"a\", \"b\"], \"b\")", "bool", "true"),
            run("has([\"a\", \"b\"], \"c\")", "bool", "false"),
            run("has_key([\"a\": 1], \"a\")", "bool", "true"),
            run("has_key([\"a\": 1], \"b\")", "bool", "false"),
            run("between(3, 1, 3)", "bool", "true"),
            run("between(4, 1, 3)", "bool", "false"),
            run("below(3, 3)", "bool", "false"),
            run("below(2.9, 3)", "bool", "true"),
            run("has_number([1, 2], 2)", "bool", "true"),
            run("has_number([1, 2], 2.5)", "bool", "false"),
            run("has_maybe([\"a\"], null)", "bool", "false"),
            run("has_maybe([\"a\"], \"a\")", "bool", "true"),
            run("chosen(3)", "str", "odd"),
            run("chosen(4)", "str", "other"),
        ],
    ),
];
