//! Values, operators, texts and records.

use super::{Case, case, fails, run};

pub const CASES: &[Case] = &[
    case(
        "ping",
        r#"route GET "/ping" { "pong" }
"#,
        &[],
    ),
    case(
        "arithmetic",
        r#"fn numbers(a: int, b: int, rate: decimal) -> decimal {
  let sum = a + b * 2 - a % b
  let half = a / b
  -half + rate * sum
}

fn floats(x: float, y: float) -> float { (x + y) / (x - y) }

fn times(a: duration, n: int) -> duration { a * n - 1s }

fn joined(a: str, b: str) -> str { a + b + a }
"#,
        &[
            run("numbers(7, 2, 0.5)", "decimal", "1.5"),
            run("floats(3f, 1f)", "float", "2.0"),
            run("times(2s, 3) == 5s", "bool", "true"),
            run("joined(\"ab\", \"-\")", "str", "ab-ab"),
            fails(
                "numbers(1, 0, 0.5)",
                "decimal",
                "fault division_by_zero",
                &["numbers:1:24"],
            ),
            fails(
                "numbers(9223372036854775807, 1, 1)",
                "decimal",
                "fault overflow",
                &["numbers:1:12"],
            ),
        ],
    ),
    case(
        "operators",
        r#"fn of_ints(a: int, b: int) -> [int] { [a + b, a - b, a * b, a % b] }

fn of_decimals(a: decimal, b: decimal) -> [decimal] { [a + b, a - b, a * b, a / b, a % b] }

fn of_floats(a: float, b: float) -> [float] { [a + b, a - b, a * b, a / b, a % b] }

fn of_durations(a: duration, b: duration, n: int) -> [duration] {
  [a + b, a - b, a * n, n * b, a / n]
}

fn ratio(a: duration, b: duration) -> decimal { a / b }

fn part(a: int, b: int) -> decimal { a / b }

fn of_times(a: time, b: time, d: duration) -> bool { a + d > b - d && a - b < d }
"#,
        &[
            run("of_ints(7, 2) == [9, 5, 14, 1]", "bool", "true"),
            run(
                "of_decimals(7.5, 2) == [9.5, 5.5, 15.0, 3.75, 1.5]",
                "bool",
                "true",
            ),
            run(
                "of_floats(7.5f, 2f) == [9.5f, 5.5f, 15f, 3.75f, 1.5f]",
                "bool",
                "true",
            ),
            run(
                "of_durations(8s, 3s, 2) == [11s, 5s, 16s, 6s, 4s]",
                "bool",
                "true",
            ),
            run("ratio(3s, 2s)", "decimal", "1.5"),
            run("part(3, 2)", "decimal", "1.5"),
        ],
    ),
    case(
        "comparisons",
        r#"type Point { x: int, y: int }

fn order(a: int, b: int) -> [bool] {
  [a < b, a <= b, a > b, a >= b, a == b, a != b]
}

fn told(all: [bool]) -> str {
  var out = ""
  for one in all { out += if one { "y" } else { "n" } }
  out
}

fn is_same(a: Point, b: Point) -> bool { a == b }

fn is_none(a: Point?) -> bool { a == null }

fn is_some(n: int?) -> bool { null != n }

fn is_it(n: int?, wanted: int) -> bool { n == wanted }

fn is_more(n: int, limit: decimal) -> bool { n > limit }

fn is_long(a: str, b: str) -> bool { !(a > b) }
"#,
        &[
            run("told(order(1, 2))", "str", "yynnny"),
            run("told(order(2, 2))", "str", "nynyyn"),
            run("told(order(3, 2))", "str", "nnyyny"),
            run("is_same({ x: 1, y: 2 }, { x: 1, y: 2 })", "bool", "true"),
            run("is_same({ x: 1, y: 2 }, { x: 1, y: 3 })", "bool", "false"),
            run("is_none(null)", "bool", "true"),
            run("is_none({ x: 1, y: 2 })", "bool", "false"),
            run("is_some(null)", "bool", "false"),
            run("is_some(0)", "bool", "true"),
            run("is_it(null, 3)", "bool", "false"),
            run("is_it(3, 3)", "bool", "true"),
            run("is_more(3, 2.5)", "bool", "true"),
            run("is_long(\"a\", \"b\")", "bool", "true"),
        ],
    ),
    case(
        "templates",
        r#"type Price = decimal(scale: 2)

fn line(name: str, price: Price, count: int, note: str?) -> str {
  "{name}: {price} x {count} \{} {note ?? "-"}\n"
}

fn alone(name: str) -> str { "{name}" }

fn as_text(price: Price, plain: decimal, is_open: bool) -> str {
  str(price) + "|" + str(plain) + "|" + str(is_open)
}
"#,
        &[
            run("line(\"tea\", 2.5, 3, null)", "str", "tea: 2.50 x 3 {} -\n"),
            run("alone(\"x\")", "str", "x"),
            run("as_text(2.5, 2.5, true)", "str", "2.50|2.5|true"),
        ],
    ),
    case(
        "conversions",
        r#"type Small = int(1..5)
type Code = str(2..3)
type Money = decimal(0..100, scale: 2)

fn maybe(n: int) -> int? { n }

fn wide(n: int) -> decimal { n }

fn wide_maybe(n: int?) -> decimal? { n }

fn small(n: int) -> Small { n }

fn loose(n: Small) -> int { n }

fn small_maybe(n: int?) -> Small? { n }

fn code(text: str) -> Code { text }

fn money(n: decimal) -> Money { n }

fn written() -> Money { 12.5 }

fn cut(x: decimal, y: float) -> int { int(x) + int(y) }

fn both(n: int) -> bool { decimal(n) == decimal(float(n)) }
"#,
        &[
            run("maybe(3)", "int?", "3"),
            run("wide(3)", "decimal", "3"),
            run("wide_maybe(null)", "decimal?", "null"),
            run("wide_maybe(4)", "decimal?", "4"),
            run("small(5)", "int", "5"),
            fails("small(6)", "int", "fault refinement", &["small:10:28"]),
            fails("small(0)", "int", "fault refinement", &["small:10:28"]),
            run("small_maybe(null)", "int?", "null"),
            run("small_maybe(2)", "int?", "2"),
            fails(
                "small_maybe(9)",
                "int?",
                "fault refinement",
                &["small_maybe:14:36"],
            ),
            run("code(\"ab\")", "str", "ab"),
            fails("code(\"abcd\")", "str", "fault refinement", &["code:16:29"]),
            run("money(0.25)", "decimal", "0.25"),
            fails(
                "money(0.125)",
                "decimal",
                "fault refinement",
                &["money:18:32"],
            ),
            fails(
                "money(100.01)",
                "decimal",
                "fault refinement",
                &["money:18:32"],
            ),
            run("written()", "decimal", "12.5"),
            run("cut(2.0, 3f)", "int", "5"),
            fails("cut(2.9, 3f)", "int", "fault conversion", &["cut:22:38"]),
            fails("cut(2, 3.5f)", "int", "fault conversion", &["cut:22:47"]),
            run("both(7)", "bool", "true"),
        ],
    ),
    case(
        "records",
        r#"type Address { street: str, town: str = "Rive", note?: str }
type Person { name: str, age: int = 7, home: Address }
type Named { name: str, title: str = "Dr", nick?: str }
type Noted { street: str, town: str, note: str = "nothing" }

fn made(street: str) -> Address { { street: street } }

fn moved(home: Address, note: str) -> Address { { ...home, town: "Otter", note: note } }

fn person(name: str) -> Person { Person(name, home: Address("Quay", note: "left")) }

fn renamed(person: Person) -> Named { person }

fn told(home: Address) -> str { "{home.street}, {home.town}, {home.note ?? "-"}" }

fn noted(home: Address) -> Noted { { ...home } }

fn noted_before(home: Address) -> Noted { { note: "before", ...home } }

fn all(person: Person) -> str {
  "{person.name} {person.age} {told(person.home)}"
}
"#,
        &[
            run("told(made(\"Quay\"))", "str", "Quay, Rive, -"),
            run(
                "told(moved(made(\"Quay\"), \"left\"))",
                "str",
                "Quay, Otter, left",
            ),
            run(
                "told({ ...moved(made(\"Quay\"), \"left\"), street: \"Pier\" })",
                "str",
                "Pier, Otter, left",
            ),
            run("all(person(\"Ann\"))", "str", "Ann 7 Quay, Rive, left"),
            // A field that may be absent stands for none that has to be there.
            run("noted(made(\"Quay\")).note", "str", "nothing"),
            run("noted_before(made(\"Quay\")).note", "str", "before"),
            run("renamed(person(\"Ann\")).title", "str", "Dr"),
            run("renamed(person(\"Ann\")).nick", "str?", "null"),
            run("renamed(person(\"Ann\")).name", "str", "Ann"),
        ],
    ),
    case(
        "lists_and_maps",
        r#"fn at(xs: [int], i: int) -> int { xs[i] }

fn part(xs: [int], a: int, b: int) -> [int] { xs[a..b] }

fn before(xs: [int], a: int, b: int) -> [int] { xs[a..<b] }

fn found(ages: map<str, int>, name: str) -> int? { ages[name] }

fn ages(a: int) -> map<str, int> { ["ann": a, "bo": a + 1, "ann": a + 2] }

fn none() -> map<str, [int]> { [:] }

fn sum(xs: [int]) -> int {
  var sum = 0
  for x in xs { sum = sum * 10 + x }
  sum
}
"#,
        &[
            run("at([4, 5, 6], 2)", "int", "6"),
            fails("at([4, 5, 6], 3)", "int", "fault index", &["at:0:34"]),
            fails("at([4, 5, 6], -1)", "int", "fault index", &["at:0:34"]),
            run("sum(part([4, 5, 6], 1, 2))", "int", "56"),
            run("sum(part([4, 5, 6], 1, 0))", "int", "0"),
            fails(
                "sum(part([4, 5, 6], 1, 3))",
                "int",
                "fault index",
                &["part:2:46"],
            ),
            run("sum(before([4, 5, 6], 0, 3))", "int", "456"),
            run("sum(before([4, 5, 6], 3, 3))", "int", "0"),
            fails(
                "sum(before([4, 5, 6], 2, 1))",
                "int",
                "fault index",
                &["before:4:48"],
            ),
            run("found(ages(3), \"ann\")", "int?", "5"),
            run("found(ages(3), \"bo\")", "int?", "4"),
            run("found(ages(3), \"cy\")", "int?", "null"),
            run("none()[\"a\"] == null", "bool", "true"),
        ],
    ),
    case(
        "errors",
        r#"error Missing(what: str, count?: int) -> 404

error Refused(times: int, message: str) -> 403

error Gone -> 410

fn told(e: Error) -> str { "{e.status} {e.name} {e.message}" }

fn missing(count: int) -> Error { Missing(what: "a", count: count) }

fn uncounted() -> Error { Missing(what: "a") }

fn own() -> str { let e = Refused(times: 7, message: "no") "{e.times} {e.status} {e.message}" }

fn of_error() -> str { let e: Error = Refused(times: 7, message: "no") e.message }

fn as_error() -> str { let e = Refused(times: 7, message: "no") told(e) }

fn same(a: Error, b: Error) -> bool { a == b && [a, b] == [b, a] }

fn among(a: Error, all: [Error]) -> bool { a in all }

fn arms(e: Error) -> str {
  risky(e) catch {
    Missing(what: "b") => "b",
    Missing(what, count) if count > 1 => "{what} {count}",
    Refused(times: 1..5) | Gone => "one of two",
    Fault(message) if message == "b" => message,
    Refused(times: 9, message) | Fault(message) => "{message}!",
    Refused(message) => message,
  }
}

fn risky(e: Error) -> str { throw e }
"#,
        &[
            run("told(uncounted())", "str", "404 Missing Missing"),
            run("own()", "str", "7 403 no"),
            run("of_error()", "str", "no"),
            run("as_error()", "str", "403 Refused no"),
            run("same(missing(1), missing(1))", "bool", "true"),
            run("same(missing(1), uncounted())", "bool", "false"),
            run("among(Gone(), [missing(1), Gone()])", "bool", "true"),
            run("among(Gone(), [missing(1)])", "bool", "false"),
            run("arms(Missing(what: \"b\"))", "str", "b"),
            run("arms(missing(2))", "str", "a 2"),
            fails(
                "arms(missing(1))",
                "str",
                "error Missing",
                &["risky:33:28", "arms:23:2"],
            ),
            fails(
                "arms(uncounted())",
                "str",
                "error Missing",
                &["risky:33:28", "arms:23:2"],
            ),
            run(
                "arms(Refused(times: 5, message: \"m\"))",
                "str",
                "one of two",
            ),
            run("arms(Refused(times: 6, message: \"m\"))", "str", "m"),
            run("arms(Refused(times: 9, message: \"m\"))", "str", "m!"),
            run("arms(Gone())", "str", "one of two"),
        ],
    ),
    case(
        "nothing_by_name",
        r#"type Note { id: int, text?: str }

fn maybe(n: int) -> int? { log.info("{n}") n }

fn erased(by_name: bool) -> bool {
  var note: Note = { id: 1, text: "a" }
  if by_name { let none = null note.text = none } else { note.text = { log.info("1") null } }
  note.text is null
}

fn is_nothing(a: [int]?, e: Error?) -> bool {
  let none = null
  a == none && none == e && none == none
}

fn is_something(a: str?) -> bool {
  let none = null
  a != none && none != a
}

fn in_order() -> bool {
  { log.info("1") null } == maybe(2) || maybe(3) == { log.info("4") null }
}
"#,
        &[
            run("erased(true)", "bool", "true"),
            run("erased(false)", "bool", "true").says(&["1"]),
            run("is_nothing(null, null)", "bool", "true"),
            run("is_nothing([], null)", "bool", "false"),
            run("is_something(null)", "bool", "false"),
            run("is_something(\"\")", "bool", "true"),
            run("in_order()", "bool", "false").says(&["1", "2", "3", "4"]),
        ],
    ),
];
