//! What belongs to the whole program: contexts, `let`s, texts that are read as
//! values, and sequences that arrive.

use super::{Case, case, fails, run};

pub const CASES: &[Case] = &[
    case(
        "literals",
        r#"route GET "/books" { "all" }

fn sizes() -> int { 2kb + 1_000 }

fn texts() -> str { '\d{2}' + "a\tb\{\"" }

fn lengths() -> bool { 90s > 1m && 1h > 59m }

fn link() -> Path { "/books" }

fn every_night() -> Cron { cron"0 3 * * *" }

fn words() -> Regex { re"^[a-z]+$" }

fn is_word(text: str) -> bool { matching(text, re"^[a-z]+$") }
"#,
        &[
            run("sizes()", "int", "3048"),
            run("texts()", "str", "\\d{2}a\tb{\""),
            run("lengths()", "bool", "true"),
            run("link()", "Path", "Path of /books"),
            run("every_night()", "Cron", "Cron of 0 3 * * *"),
            run("words()", "Regex", "Regex of 0"),
        ],
    )
    .alone(),
    case(
        "contexts",
        r#"context user: str { "Ann" + "!" }

context level: int { pause(1ms) user.len() }

fn both() -> str { "{user}{level}" }

fn as_argument() -> int { sum(level, level) }

fn sum(a: int, b: int) -> int { a * 10 + b }
"#,
        &[
            run("both()", "str", "Ann!4").keeps(1),
            run("as_argument()", "int", "44").keeps(1),
        ],
    ),
    case(
        "lets",
        r#"let base: int = 3

let doubled: int = base * factor()

let names: [str] = ["a", last]

let last: str = "z"

let adds: (int) -> int = (x) => x + doubled

fn factor() -> int { base - 1 }

fn all(n: int) -> str { "{adds(n)}{names[1]}" }
"#,
        &[run("all(4)", "str", "10z")],
    )
    .alone(),
    case(
        "parsing",
        r#"type Small = int(1..5)
type Price = decimal(0..100, scale: 2)
type Code = str(2..3, re"^[a-z]+$")

enum Level { low, middle, high }

fn small(text: str) -> Small { Small.parse(text) }

fn number(text: str) -> int { int.parse(text) }

fn price(text: str) -> Price { Price.parse(text) }

fn code(text: str) -> Code { Code.parse(text) }

fn level(text: str) -> Level { Level.parse(text) }

fn levels() -> [Level] { Level.cases() }

fn third() -> bool { levels()[2] == .high }
"#,
        &[
            run("small(\"5\")", "int", "5"),
            fails(
                "small(\"6\")",
                "int",
                "error Invalid(errors: [FieldError(field: , code: range, message: app.Small)])",
                &[],
            ),
            fails(
                "small(\"x\")",
                "int",
                "error Invalid(errors: [FieldError(field: , code: type, message: app.Small)])",
                &[],
            ),
            run("number(\"-12\")", "int", "-12"),
            run("price(\"12.5\")", "decimal", "12.5"),
            fails(
                "price(\"100.125\")",
                "decimal",
                "error Invalid(errors: [FieldError(field: , code: range, message: app.Price), \
                 FieldError(field: , code: range, message: app.Price)])",
                &[],
            ),
            run("code(\"abc\")", "str", "abc"),
            fails(
                "code(\"ABCD\")",
                "str",
                "error Invalid(errors: [FieldError(field: , code: length, message: app.Code), \
                 FieldError(field: , code: pattern, message: app.Code)])",
                &[],
            ),
            run("level(\"high\") == .high", "bool", "true"),
            fails(
                "level(\"none\")",
                "Level",
                "error Invalid(errors: [FieldError(field: , code: type, message: app.Level)])",
                &[],
            ),
            run("levels()", "[Level]", "[Enum(0), Enum(1), Enum(2)]"),
            run("third()", "bool", "true"),
        ],
    )
    .alone(),
    case(
        "arriving",
        r#"table Book { title: str, pages: int }

fn total(numbers: stream<int>, most: int) -> int {
  var sum = 0
  for n in numbers {
    if n > most { return sum }
    if n < 0 { continue }
    if n == 0 { break }
    sum += n
  }
  sum
}

fn longest(books: query<Book>) -> str {
  var title = ""
  var pages = 0
  for book in books {
    if book.pages > pages { pages = book.pages title = book.title }
  }
  title
}

fn last(names: stream<str>) -> str {
  var last = "none"
  for name in names { last = name }
  last
}

fn behind(names: stream<str>, stop: str) -> str {
  var last = "none"
  for name in names { if last == stop { return name + "!" } last = name }
  last
}

fn place(xs: [int], places: stream<int>) -> int {
  var sum = 0
  for n in places { sum += xs[n] }
  sum
}

fn met(all: stream<int>, some: query<int>) -> int {
  var count = 0
  for a in all {
    for b in some {
      if a == b { return a * 10 + count }
      if b == 0 { break }
      if a > 7 { count += 1 continue }
      count += 2
    }
  }
  -count
}
"#,
        &[],
    ),
    case(
        "rows",
        r#"table Seat {
  row: int,
  taken_by: str?,
  require row in 1..40 else "no such row"
  require taken_by == null || apply(() => row) != 13 else "nobody sits there"
}

fn is_free(seat: Seat) -> bool { seat.taken_by is null }

table Shelf { width: int, label: str?, require width in 1..40 else "too wide" }

fn first_width() -> int {
  let shelves: [Shelf] = []
  for shelf in shelves { return shelf.width }
  7
}

table Unnamed { key: str, require 1 < 2 else "never" }
"#,
        &[run("first_width()", "int", "7")],
    ),
];
