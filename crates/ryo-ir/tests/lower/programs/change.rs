//! Assignments, what must hold after them, calls of functions, and what they
//! leave out.

use super::{Case, case, fails, run};

pub const CASES: &[Case] = &[
    case(
        "assignments",
        r#"type Line { name: str, count: int, note?: str }
type Cart { lines: [Line], total: int }

fn cart() -> Cart {
  { lines: [{ name: "a", count: 1 }, { name: "b", count: 2 }], total: 3 }
}

fn told(cart: Cart) -> str {
  var out = "{cart.total}"
  for line in cart.lines { out += " {line.name}{line.count}{line.note ?? "-"}" }
  out
}

fn whole(n: int) -> int {
  var x = n
  x = x + 1
  x *= 2
  x
}

fn text(name: str) -> str {
  var out = name
  out += "!"
  out = out + out
  out
}

fn nested(i: int, count: int) -> str {
  var cart = cart()
  let before = cart
  cart.lines[i].count = count
  cart.lines[i].name += "x"
  cart.lines[i].note = "n"
  cart.total += count
  told(before) + ";" + told(cart)
}

fn absent(note: str?) -> str {
  var line: Line = { name: "a", count: 1, note: "old" }
  line.note = note
  line.note ?? "none"
}

fn entry(name: str, age: int) -> map<str, int> {
  var ages = ["ann": 1]
  ages[name] = age
  ages
}

fn second(xs: [[int]], n: int) -> int {
  var ys = xs
  ys[1][0] = n
  ys[1][0] * 10 + xs[1][0]
}

fn apart(n: int) -> int {
  var x = n
  x = 5
  n * 10 + x
}
"#,
        &[
            run("apart(1)", "int", "15"),
            run("whole(4)", "int", "10"),
            run("text(\"a\")", "str", "a!a!"),
            run("nested(1, 5)", "str", "3 a1- b2-;8 a1- bx5n"),
            fails("nested(2, 5)", "str", "fault index", &["nested:30:2"]),
            run("absent(null)", "str", "none"),
            run("absent(\"new\")", "str", "new"),
            run("entry(\"ann\", 7)[\"ann\"]", "int?", "7"),
            run("entry(\"bo\", 7)[\"ann\"]", "int?", "1"),
            run("entry(\"bo\", 7)[\"bo\"]", "int?", "7"),
            run("second([[1], [2]], 5)", "int", "52"),
        ],
    ),
    case(
        "order_in_places",
        r#"fn show(n: int) -> int { log.info("{n}") n }

fn past_end() -> void {
  var xs = [1, 2]
  xs[9] = show(1)
}

fn past_end_op() -> void {
  var xs = [1, 2]
  xs[9] += show(1)
}

fn indexes() -> int {
  var xs = [[1, 2], [3, 4]]
  xs[show(1)][show(0)] = show(5) + xs[1][0]
  xs[1][0]
}

fn from_before() -> int {
  var x = 1
  x += { x = 10 x }
  x
}

fn operand() -> int {
  var x = 1
  x + { x = 2 x } * 10 + x
}

fn texts() -> str {
  var s = "a"
  s + { s = "b" s } + s
}

fn elements() -> str {
  var xs = ["a", "b"]
  xs[0] + { xs[0] = "c" xs[0] } + xs[0]
}

fn listed() -> [str] {
  var s = "a"
  [s, { s = "b" s }, s]
}

fn index_changes() -> int {
  var i = 0
  var xs = [10, 20, 30]
  xs[i] = { i = 2 i }
  xs[i] += { i = 1 5 }
  xs[0] * 100 + xs[2]
}
"#,
        &[
            fails("past_end()", "void", "fault index", &["past_end:4:2"]).says(&["1"]),
            fails("past_end_op()", "void", "fault index", &["past_end_op:9:2"]).says(&[]),
            run("indexes()", "int", "8").says(&["1", "0", "5"]),
            run("from_before()", "int", "11"),
            run("operand()", "int", "23"),
            run("texts()", "str", "abb"),
            run("elements()", "str", "acc"),
            run("listed()[0]", "str", "a"),
            run("listed()[2]", "str", "b"),
            run("index_changes()", "int", "235"),
        ],
    ),
    case(
        "invariants",
        r#"type Span {
  low: int
  high: int
  require low <= high else "low must not be above high"
  require high < 100 else "high is too high"
}
type Room { span: Span, seats: int require seats <= span.high else "too many seats" }
type Few = map<str, int>(..2)

fn span(low: int, high: int) -> Span { { low: low, high: high } }

fn wider(low: int, high: int) -> int {
  var span = span(1, 5)
  span.high = high
  span.low = low
  span.high - span.low
}

fn room(high: int) -> int {
  var room: Room = { span: { low: 1, high: 5 }, seats: 4 }
  room.span.high = high
  room.seats
}

fn full(name: str) -> int {
  var few: Few = ["a": 1, "b": 2]
  few[name] = 3
  few.len()
}
"#,
        &[
            run("wider(2, 9)", "int", "7"),
            fails("wider(2, 0)", "int", "fault refinement", &["wider:13:2"]),
            fails("wider(8, 7)", "int", "fault refinement", &["wider:14:2"]),
            fails(
                "span(1, 100).low",
                "int",
                "fault refinement",
                &["span:9:39"],
            ),
            run("room(4)", "int", "4"),
            fails("room(3)", "int", "fault refinement", &["room:20:2"]),
            fails("room(0)", "int", "fault refinement", &["room:20:2"]),
            run("full(\"a\")", "int", "2"),
            fails("full(\"c\")", "int", "fault refinement", &["full:26:2"]),
        ],
    ),
    case(
        "calls",
        r#"fn show(n: int) -> int { log.info("{n}") n }

fn sum(a: int, b: int = 10, c: int = a * b) -> int { a * 10000 + b * 100 + c }

fn labels() -> int { sum(show(1), c: show(3)) }

fn order() -> int { sum(b: show(2), a: show(1)) }

fn fact(n: int) -> int { if n < 2 { 1 } else { n * fact(n - 1) } }

fn first<T>(a: T, b: T) -> T { a }

fn generic(name: str) -> str { "{first(1, 2)}{first(name, "b")}" }

fn nothing(n: int) { show(n) }

fn is_empty(xs: [str] = []) -> bool { xs.len() == 0 }

fn later(a: int = show(5), b: int = show(a + 1), c: int = 0) -> int { a * 100 + b * 10 + c }

fn stop(n: int) -> never { stop(6 % n) }

fn checked(n: int) -> int {
  if n < 0 { stop(-n) }
  n
}

fn maybe(n: int? = 1) -> int { n ?? 0 }
"#,
        &[
            run("later(c: show(7))", "int", "567").says(&["7", "5", "6"]),
            run("later(show(1))", "int", "120").says(&["1", "2"]),
            run("sum(1)", "int", "11010"),
            run("sum(1, 2)", "int", "10202"),
            run("labels()", "int", "11003").says(&["1", "3"]),
            run("order()", "int", "10202").says(&["2", "1"]),
            run("fact(10)", "int", "3628800"),
            fails("fact(21)", "int", "fault overflow", &["fact:8:47"]),
            run("generic(\"a\")", "str", "1a"),
            run("nothing(3)", "void", "nothing"),
            run("is_empty()", "bool", "true"),
            run("checked(4)", "int", "4"),
            run("maybe()", "int", "1"),
            run("maybe(null)", "int", "0"),
            fails(
                "checked(-4)",
                "int",
                "fault division_by_zero",
                &["stop:20:32", "stop:20:27", "stop:20:27", "checked:23:13"],
            ),
        ],
    ),
    case(
        "changed_beside",
        r#"fn told(xs: [int]) -> str {
  var out = ""
  for x in xs { out += "{x}" }
  out
}

fn pair(xs: [int], ys: [int]) -> str { told(xs) + "," + told(ys) }

fn pushed_behind() -> str {
  var xs = [1]
  pair(xs, { xs.push(2) xs })
}

fn doubled() -> str {
  var xs = [1, 2]
  xs += xs
  told(xs)
}

fn first_of_more(xs: [int], n: int) -> int {
  if xs is [x, ...rest] && rest.len() > n { x } else { -1 }
}

fn longer(s: str, all: [[int]]) -> str {
  if (s + "a") is x && all is [[_, ...rest], [2]] && rest.len() > 1 { x } else { "none" }
}

fn replaced() -> str {
  var names = ["a"]
  if names is [name, ...] && { names = [] names.len() == 0 } { name } else { "none" }
}

fn null_in_turn(n: int?) -> int {
  match n {
    2 => 2
    m if m == null => 1
    null => 3
    _ => 4
  }
}
"#,
        &[
            run("pushed_behind()", "str", "1,12"),
            run("doubled()", "str", "1212"),
            run("first_of_more([1, 2], 0)", "int", "1"),
            run("first_of_more([1, 2], 1)", "int", "-1"),
            run("first_of_more([], 0)", "int", "-1"),
            run("longer(\"a\", [[1, 2, 3], [2]])", "str", "aa"),
            run("longer(\"a\", [[1, 2], [2]])", "str", "none"),
            run("longer(\"a\", [[1, 2], [3]])", "str", "none"),
            run("longer(\"a\", [[1]])", "str", "none"),
            run("replaced()", "str", "a"),
            run("null_in_turn(null)", "int", "1"),
            run("null_in_turn(2)", "int", "2"),
            run("null_in_turn(5)", "int", "4"),
        ],
    ),
    case(
        "updating",
        r#"type Few = [int](..3)
type Box { items: [int], name: str }

fn four_times() -> int {
  var few: Few = [1]
  few.push(2)
  few.push(3)
  few.push(4)
  few.len()
}

fn kept() -> str {
  var few: Few = [1, 2, 3]
  let out = attempt(() => { few.len() })
  "{out}"
}

fn attempt(f: () -> int) -> int { f() }

fn popped() -> str {
  var xs = [1, 2, 3]
  let last = xs.pop()
  "{last ?? 0}{xs.len()}"
}

fn in_field() -> int {
  var box: Box = { items: [1], name: "b" }
  let before = box
  box.items.push(5)
  box.items.push(box.items.len())
  before.items.len() * 100 + box.items[1] * 10 + box.items[2]
}

fn in_element() -> int {
  var rows = [[1], [2]]
  rows[1].push(7)
  rows[0].push(rows[1].len())
  rows[0][1] * 10 + rows[1][1]
}

fn itself() -> int {
  var xs = [1]
  xs.push({ xs = [8, 9] 5 })
  xs.len() * 10 + xs[1]
}

fn past_end() -> void {
  var rows = [[1]]
  rows[9].push(show(1))
}

fn show(n: int) -> int { log.info("{n}") n }

fn left_in_the_argument(n: int) -> int {
  var rows = [[1], [2]]
  for k in [1, 2] { rows[k - 1].push({ if k == n { break } k }) }
  rows[0].len() * 10 + rows[1].len()
}

fn gone_on_in_the_argument() -> int {
  var box: Box = { items: [], name: "b" }
  for k in [1, 2, 3] { box.items.push({ if k == 2 { continue } k }) }
  box.items.len() * 10 + box.items[1]
}

fn grown(more: [int]) -> int {
  var few: Few = [1]
  few += more
  few.len()
}
"#,
        &[
            fails(
                "four_times()",
                "int",
                "fault refinement",
                &["four_times:7:2"],
            ),
            run("popped()", "str", "32"),
            run("in_field()", "int", "152"),
            run("in_element()", "int", "27"),
            run("itself()", "int", "25"),
            fails("past_end()", "void", "fault index", &["past_end:48:2"]).says(&[]),
            run("left_in_the_argument(1)", "int", "11"),
            run("left_in_the_argument(2)", "int", "21"),
            run("left_in_the_argument(3)", "int", "22"),
            run("gone_on_in_the_argument()", "int", "23"),
            run("grown([2, 3])", "int", "3"),
            fails(
                "grown([2, 3, 4])",
                "int",
                "fault refinement",
                &["grown:67:2"],
            ),
        ],
    ),
];
