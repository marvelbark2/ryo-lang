//! Function values, what can wait, and the forms of a call of the library.

use super::{Case, case, fails, run};

pub const CASES: &[Case] = &[
    case(
        "lambdas",
        r#"fn adder(n: int) -> (int) -> int { (x) => x + n }

fn twice(f: (int) -> int, x: int) -> int { f(f(x)) }

fn double(x: int) -> int { x * 2 }

fn by_name(x: int) -> int { twice(double, x) }

fn constant() -> () -> int { () => 7 }

fn captured(name: str, xs: [str]) -> str {
  let all = xs.map((x) => { let y = name + x y + name })
  "{all[0]}{all[1]}"
}

fn deep(n: int) -> () -> () -> int { () => () => n + 1 }

fn native() -> int {
  let f: (str) -> int = len
  f("abc")
}

fn first<T>(a: T, b: T) -> T { a }

fn instance() -> int {
  let f: (int, int) -> int = first
  let g: (int, int) -> int = first
  f(1, 2) * 10 + g(3, 4)
}

type Rule { name: str, holds: (int) -> bool }

fn holds(rule: Rule, n: int) -> bool { rule.holds(n) }

fn kept_in_record(limit: int, n: int) -> bool {
  holds({ name: "limit", holds: (x) => x < limit }, n)
}

fn argument_first(f: (int) -> int) -> int { f({ return 1 }) }

fn begun(n: int, name: str) -> str {
  let made = () => {
    var next = n
    next += 1
    var other = name
    other += "!"
    "{n}{next}{name}{other}"
  }
  made()
}
"#,
        &[
            run("adder(3)(4)", "int", "7"),
            run("by_name(5)", "int", "20"),
            run("constant()()", "int", "7"),
            run("captured(\"a\", [\"b\", \"c\"])", "str", "abaaca"),
            run("deep(4)()()", "int", "5"),
            run("native()", "int", "3"),
            run("instance()", "int", "13"),
            run("kept_in_record(3, 2)", "bool", "true"),
            run("kept_in_record(3, 3)", "bool", "false"),
            run("argument_first(double)", "int", "1"),
            run("begun(1, \"a\")", "str", "12aa!"),
        ],
    ),
    case(
        "waiting",
        r#"fn rest(length: duration) -> int { pause(length) 1 }

fn after_rest() -> int { rest(1ms) + 1 }

fn not_waiting() -> int { plain(1) + 1 }

fn plain(n: int) -> int { n * 2 }

fn by_name(names: [str]) -> [str] { names.map(fetch) }

fn by_value(names: [str]) -> [str] { names.map((name) => fetch(name) + "!") }

fn by_pure_value(names: [str]) -> [int] { names.map((name) => name.len()) }

fn through_value(length: duration) -> int {
  let f = () => { pause(length) 3 }
  f()
}

fn through_parameter(f: () -> int) -> int { f() }

fn without_body(to: str) { sent(to, "text") }
"#,
        &[
            run("after_rest()", "int", "2"),
            run("not_waiting()", "int", "3"),
            run("by_name([\"a\", \"b\"])[1]", "str", "b"),
            run("by_value([\"a\", \"b\"])[1]", "str", "b!"),
            run("by_pure_value([\"a\", \"bc\"])[1]", "int", "2"),
            run("through_value(1ms)", "int", "3"),
            run("through_parameter(() => 5)", "int", "5"),
        ],
    )
    .without(&["a function of the library in Ryo"]),
    case(
        "parallel",
        r#"type Pair { low: int, high: int }

fn pure(a: int, b: int) -> int {
  parallel {
    let x = a + b
    let y = a * b
  }
  x * 100 + y
}

fn apart(name: str) -> str {
  parallel {
    let { low, high } = pair(1)
    log.info(name)
  }
  parallel {
    pause(1ms)
    let text = fetch(name)
  }
  "{low}{high}{text}"
}

fn pair(n: int) -> Pair { { low: n, high: n + 1 } }

fn failing(n: int) -> int {
  parallel {
    let x = 10 % n
    let y = 1
  }
  x + y
}

fn unused(name: str) -> str {
  parallel {
    fetch(name)
    let text = fetch(name + "!")
  }
  text
}

fn uneven(xs: [int], ys: [int]) -> int {
  parallel {
    let [x] = xs
    let [y] = ys
  }
  x + y
}
"#,
        &[
            run("pure(3, 4)", "int", "712"),
            run("apart(\"x\")", "str", "12x").says(&["x"]),
            run("failing(3)", "int", "2"),
            fails("failing(0)", "int", "fault division_by_zero", &[]),
            run("unused(\"x\")", "str", "x!"),
            run("uneven([1], [2])", "int", "3"),
            // The first that does not fit, though none of the others does.
            fails("uneven([], [])", "int", "fault index", &["uneven:42:8"]),
        ],
    ),
    case(
        "library_forms",
        r#"job remind(to: str, times: int = 2, note: str?) { }

context user: str { "Ann" }
context level: int { 3 }

fn type_as_argument() -> int { default_of(str) + default_of([int], 4) }

fn as_job(to: str) { enqueue(remind, to, note: null) }

fn with_contexts(name: str) -> int {
  with_context(user: name, level: 4) { name.len() }
}

fn choice(names: [str]) -> str { shown("a", "text") + shown("b", names) }

fn by_default() -> int { halved(6) + halved(6, 1) }

fn two_widths(x: decimal) -> decimal { second(1, x) + second(x, 2) }

fn block() -> int { apply() { 4 } }

fn in_ryo() -> int { twice_in_ryo(2, (x) => x * 5) }
"#,
        &[
            run("type_as_argument()", "int", "72"),
            run("as_job(\"Bo\")", "void", "nothing")
                .says(&["remind(to: Bo, times: 2, note: null)"]),
            run("with_contexts(\"Bo\")", "int", "2").says(&["with user: Bo, level: 4"]),
            run("choice([\"a\", \"b\"])", "str", "a:textb:a"),
            run("by_default()", "int", "1207"),
            run("two_widths(0.5)", "decimal", "2.5"),
            run("block()", "int", "4"),
            run("in_ryo()", "int", "50"),
        ],
    ),
    case(
        "old_values",
        r#"type Few = [int](..3)

fn seen_later() -> int {
  var few: Few = [1, 2, 3]
  var name = "a"
  defer { log.info("{few.len()}{name}") }
  name += "b"
  few.push(4)
  few.len()
}

fn not_seen() -> int {
  var few: Few = [1, 2, 3]
  few.push(4)
  few.len()
}

fn required(count: int) -> int {
  require count > 0 else "none"
  count
}

type Span { low: int, high: int require low <= high else "low above high" }

fn crossed() -> int {
  var span: Span = { low: 1, high: 2 }
  defer { log.info("{span.low}") }
  span.low = 3
  span.low
}

fn crossed_unseen() -> int {
  var span: Span = { low: 1, high: 2 }
  span.low = 3
  span.low
}

fn given_back(n: int, name: str) -> str {
  var count = n
  var told = name
  let next = () => { count }
  defer { log.info("{count}{told}") }
  told += "b"
  told
}

fn counted(n: int) -> int {
  var count = n
  defer { log.info("{count}") }
  count += 1
  count
}

fn first_of_two(names: [str]) -> str {
  if names is [first, ...] && names is [_, second] {
    defer { log.info(first) }
    second
  } else { "none" }
}

fn told_in_turn(s: str) -> str {
  if (s + "x") is x && (x + "y") is y && y != "xy" && (y + "z") is z && z != "axyz" {
    defer { log.info(x + y + z) }
    z
  } else { "none" }
}

fn told_in_a_guard(s: str) -> str {
  match s {
    m if (m + "x") is y && y == "ax" => { defer { log.info(y) } y }
    _ => "no"
  }
}
"#,
        &[
            run("given_back(1, \"a\")", "str", "ab").says(&["1ab"]),
            run("counted(1)", "int", "2").says(&["2"]),
            run("first_of_two([\"a\", \"b\"])", "str", "b").says(&["a"]),
            run("first_of_two([\"a\"])", "str", "none").says(&[]),
            run("told_in_turn(\"b\")", "str", "bxyz").says(&["bxbxybxyz"]),
            run("told_in_turn(\"a\")", "str", "none").says(&[]),
            run("told_in_turn(\"\")", "str", "none").says(&[]),
            run("told_in_a_guard(\"a\")", "str", "ax").says(&["ax"]),
            run("told_in_a_guard(\"b\")", "str", "no").says(&[]),
            fails("crossed()", "int", "fault refinement", &["crossed:27:2"]).says(&["1"]),
            fails(
                "crossed_unseen()",
                "int",
                "fault refinement",
                &["crossed_unseen:33:2"],
            ),
            fails(
                "seen_later()",
                "int",
                "fault refinement",
                &["seen_later:7:2"],
            )
            .says(&["3ab"]),
            fails("not_seen()", "int", "fault refinement", &["not_seen:13:2"]),
        ],
    ),
    case(
        "defaults_of_receivers",
        r#"type Pile { cards: [str] }

fn told(text: str) -> str { log.info(text) text }

fn of_a_variable(place: int?) -> int {
  var xs = [7, 8]
  let at = if place is null { xs.put(9) } else { xs.put(9, place!) }
  at * 10 + xs.len()
}

fn of_a_field() -> int {
  var pile: Pile = { cards: ["a"] }
  pile.cards.put("b") * 10 + pile.cards.len()
}

fn of_an_element() -> int {
  var xs = [[1], [1, 2, 3]]
  xs[1].put(4) * 10 + xs[1].len()
}

fn after_the_arguments() -> int {
  var xs = [told("a")]
  xs.put({ xs = [] told("b") }) * 10 + xs.len()
}
"#,
        &[
            run("of_a_variable(null)", "int", "23"),
            run("of_a_variable(5)", "int", "53"),
            run("of_a_field()", "int", "12"),
            run("of_an_element()", "int", "34"),
            run("after_the_arguments()", "int", "12").says(&["a", "b"]),
        ],
    ),
    case(
        "lambdas_in_invariants",
        r#"type Shelf {
  room: int,
  books: [int],
  require apply(() => room) > 0 else "no room"
  require books.map((pages) => apply(() => pages + room)).len() <= room else "too many"
  require apply(() => 1) == 1 else "never"
}

fn shelf(room: int, books: [int]) -> Shelf { { room: room, books: books } }

fn filled(room: int) -> int {
  var shelf = shelf(room, [10])
  shelf.books.push(20)
  shelf.room -= 1
  shelf.room
}
"#,
        &[
            run("shelf(2, [10, 20]).room", "int", "2"),
            fails(
                "shelf(0, []).room",
                "int",
                "fault refinement",
                &["shelf:8:45"],
            ),
            fails(
                "shelf(1, [10, 20]).room",
                "int",
                "fault refinement",
                &["shelf:8:45"],
            ),
            run("filled(3)", "int", "2"),
            fails("filled(1)", "int", "fault refinement", &["filled:12:2"]),
            fails("filled(2)", "int", "fault refinement", &["filled:13:2"]),
        ],
    ),
];
