//! What fails, and what runs then.

use super::{Case, case, fails, run};

pub const CASES: [Case; 11] = [
    case(
        "thrown",
        r#"error Gone -> 410

error Low(by: int) -> 400

fn gone() -> int { throw Gone() }

fn low(n: int) -> int {
  let found = if n < 0 { throw Low(by: 0 - n) } else { n }
  found + 1
}

fn given(e: Error) -> int { throw e }

fn made(n: int) -> Low { log.info("{n}") Low(by: n) }

fn from_a_call(n: int) -> int { throw made(n) }

fn again(n: int) -> int { low(n) catch e => throw e }

fn in_an_operand(n: int?) -> int { 1 + (n ?? throw Gone()) }

fn beside(n: int) -> [str] { ["{n}", if n > 0 { "b" } else { throw Gone() }] }
"#,
        &[
            fails("gone()", "int", "error Gone", &["gone:4:19"]),
            run("low(3)", "int", "4"),
            fails("low(0 - 3)", "int", "error Low", &["low:7:25"]),
            fails("given(Gone())", "int", "error Gone", &["given:11:28"]),
            fails("from_a_call(1)", "int", "error Low", &["from_a_call:15:32"]).says(&["1"]),
            fails("again(0 - 3)", "int", "error Low", &["again:17:44"]),
            run("again(3)", "int", "4"),
            run("in_an_operand(4)", "int", "5"),
            fails(
                "in_an_operand(null)",
                "int",
                "error Gone",
                &["in_an_operand:19:45"],
            ),
            fails("beside(0)", "[str]", "error Gone", &["beside:21:61"]),
        ],
    ),
    case(
        "required",
        r#"error Full(at: int) -> 409

fn bare(n: int) -> int {
  require n > 0
  n
}

fn told(n: int, what: str) -> int {
  require n > 0 else "only {what}"
  n
}

fn asked(n: int) -> Full { log.info("asked") Full(at: n) }

fn by_error(n: int) -> int {
  require n > 0 else asked(n)
  n
}

fn by_names(xs: [int]) -> int {
  require xs is [first, ...rest] && first > 0 else "none of {xs.len()}"
  require rest is [second, ...] else Full(at: first)
  first * 100 + second * 10 + rest.len()
}

fn text_of(n: int) -> str {
  let ends = { told(n, "more") "fine" } catch {
    Invalid(errors, status) => "{status}|{errors.len()}|{errors[0].field}|{errors[0].code}|{errors[0].message}",
  }
  ends
}

fn refused(n: int) -> str {
  let ends = { bare(n) "fine" } catch { Forbidden(message, status) => "{status}|{message}" }
  ends
}
"#,
        &[
            run("bare(1)", "int", "1"),
            fails("bare(0)", "int", "error Forbidden", &["bare:3:2"]),
            run("told(1, \"a\")", "int", "1"),
            fails("told(0, \"a\")", "int", "error Invalid", &["told:8:2"]),
            run("by_error(1)", "int", "1").says(&[]),
            fails("by_error(0)", "int", "error Full", &["by_error:15:2"]).says(&["asked"]),
            run("by_names([1, 2, 3])", "int", "122"),
            fails(
                "by_names([0, 2])",
                "int",
                "error Invalid",
                &["by_names:20:2"],
            ),
            fails("by_names([])", "int", "error Invalid", &["by_names:20:2"]),
            fails("by_names([1])", "int", "error Full", &["by_names:21:2"]),
            run("text_of(0)", "str", "422|1||custom|only more"),
            run("text_of(1)", "str", "fine"),
            run("refused(0)", "str", "403|"),
        ],
    ),
    case(
        "required_or_left",
        r#"error Full(at: int) -> 409

fn or_back(xs: [int], by: int) -> int {
  require xs is [first, ...rest] && first > by else {
    if by == 3 { return xs.len() }
    Full(at: by)
  }
  first * 10 + rest.len()
}

fn or_on(rows: [[int]]) -> int {
  var sum = 0
  for row in rows {
    require row is [first, ...rest] && first > 0 else {
      if row.len() == 2 { continue }
      if row.len() == 3 { break }
      Full(at: sum)
    }
    sum += first * 10 + rest.len()
  }
  sum
}
"#,
        &[
            run("or_back([4, 5], 3)", "int", "41"),
            run("or_back([1, 5], 3)", "int", "2"),
            run("or_back([], 3)", "int", "0"),
            fails("or_back([1], 2)", "int", "error Full", &["or_back:3:2"]),
            run("or_on([[1, 2], [0, 2], [3]])", "int", "41"),
            run("or_on([[1, 2], [0, 2, 2], [3]])", "int", "11"),
            fails("or_on([[1], [0]])", "int", "error Full", &["or_on:13:4"]),
        ],
    ),
    case(
        "caught",
        r#"error Gone -> 410

error Low(by: int) -> 400

fn risky(n: int) -> int {
  if n == 0 { throw Gone() }
  if n < 0 { throw Low(by: 0 - n) }
  100 % (n - 1)
}

fn by_name(n: int) -> str { "{risky(n)}" catch e => "{e.status} {e.message}" }

fn by_nothing(n: int) -> int { risky(n) catch _ => 7 }

fn by_arms(n: int) -> int { risky(n) catch { Gone => 1, Low(by) => by } }

fn with_faults(n: int) -> str {
  "{risky(n)}" catch {
    Fault(name) if n == 2 => name,
    Low(by) => "{by}",
    Fault(name, message) => "{name} {message.len() > 0}",
    e => e.name,
  }
}

fn one_guard(n: int, holds: bool) -> str {
  "{risky(n)}" catch {
    Low(message: text) | Fault(name: text) if holds => "{text}?",
    Gone | Fault => "others",
    _ => "low",
  }
}

fn names_take_no_fault(n: int) -> str {
  "{risky(n)}" catch { e if n == 0 => e.name, _ => "any" }
}

fn nested(n: int) -> int {
  (risky(n) catch { Gone => risky(1) }) catch { Low(by) => by, Fault => 0 - 1 }
}

fn in_an_arm(n: int) -> int { risky(n) catch { Gone => risky(0), Low => 5 } }

fn left(from: int) -> int {
  var sum = 0
  for i in 0..4 {
    let text = "{i}"
    sum += risky(i - from) catch {
      Gone => { continue },
      Low(message) => { log.info(message) break },
      Fault(message) => { log.info(text) return 0 - message.len() },
    }
  }
  sum
}

fn left_by_the_operand(n: int) -> int {
  let found = { if n == 1 { return 9 } risky(n) } catch _ => 8
  found
}

fn changed(n: int) -> str {
  var text = "a"
  let ends = { text += "b" let found = risky(n) text += "c" found } catch _ => text.len()
  "{text}{ends}"
}

fn for_nothing(n: int) {
  risky(n) catch { Gone => log.info("gone") }
  risky(n) catch _ => log.info("any")
}

fn of_a_value(fault: Fault) -> str { "{fault.name}: {fault.message}" }

fn behind_a_name(n: int) -> str {
  "{risky(n)}" catch { Gone => "gone", _ => "any", Fault(name) => name }
}
"#,
        &[
            run("by_name(3)", "str", "0"),
            run("by_name(0)", "str", "410 Gone"),
            run("by_name(0 - 2)", "str", "400 Low"),
            fails(
                "by_name(1)",
                "str",
                "fault division_by_zero",
                &["risky:7:2", "by_name:10:30"],
            ),
            run("by_nothing(0)", "int", "7"),
            fails(
                "by_nothing(1)",
                "int",
                "fault division_by_zero",
                &["risky:7:2", "by_nothing:12:31"],
            ),
            run("by_arms(0)", "int", "1"),
            run("by_arms(0 - 4)", "int", "4"),
            run("with_faults(0)", "str", "Gone"),
            run("with_faults(0 - 4)", "str", "4"),
            run("with_faults(1)", "str", "division_by_zero true"),
            run("with_faults(2)", "str", "0"),
            run("one_guard(0, true)", "str", "others"),
            run("one_guard(0 - 1, true)", "str", "Low?"),
            run("one_guard(0 - 1, false)", "str", "low"),
            run("one_guard(1, true)", "str", "division_by_zero?"),
            run("one_guard(1, false)", "str", "others"),
            run("names_take_no_fault(0)", "str", "Gone"),
            run("names_take_no_fault(0 - 1)", "str", "any"),
            fails(
                "names_take_no_fault(1)",
                "str",
                "fault division_by_zero",
                &["risky:7:2", "names_take_no_fault:34:4"],
            ),
            run("behind_a_name(0)", "str", "gone"),
            run("behind_a_name(0 - 1)", "str", "any"),
            run("behind_a_name(1)", "str", "division_by_zero"),
            run("nested(0)", "int", "-1"),
            run("nested(0 - 6)", "int", "6"),
            fails(
                "in_an_arm(0)",
                "int",
                "error Gone",
                &["risky:5:14", "in_an_arm:41:55"],
            ),
            run("in_an_arm(0 - 1)", "int", "5"),
            run("left(0 - 2)", "int", "1"),
            run("left(1)", "int", "0").says(&["Low"]),
            run("left(0)", "int", "-16").says(&["1"]),
            run("left_by_the_operand(1)", "int", "9"),
            run("left_by_the_operand(0)", "int", "8"),
            run("left_by_the_operand(3)", "int", "0"),
            run("changed(0)", "str", "ab2"),
            run("changed(3)", "str", "abc0"),
            run("for_nothing(0)", "void", "nothing").says(&["gone", "any"]),
            fails(
                "for_nothing(0 - 1)",
                "void",
                "error Low",
                &["risky:6:13", "for_nothing:68:2"],
            )
            .says(&[]),
        ],
    ),
    case(
        "savepoints",
        r#"error Gone -> 410

fn sends(text: str) -> int { write_row(text) catch _ => 0 }

fn emits(text: str) -> int { emit_event(text) catch _ => 0 }

fn enqueues(text: str) -> int { enqueue_job(text) catch _ => 0 }

fn publishes(text: str) -> int { publish_text(text) catch _ => 0 }

fn pure(n: int) -> int { 10 % n catch { Fault => 0 } }

fn asleep(n: int) -> int { { pause(1ms) 10 % n } catch { Fault => 0 } }

fn asks(name: str) -> str { fetch(name) catch { Late => "late" } }

fn arms(n: int) -> int {
  { write_row("a") 10 % n } catch {
    Gone => 0,
    Fault(name) if name == "a" => 1,
  }
}

fn left(n: int) -> int {
  var sum = 0
  for i in 1..3 {
    sum += { write_row("a") if i == n { break } if i == n + 1 { return 100 } i } catch _ => 0
  }
  sum
}

fn two(n: int) -> int {
  {
    let first = write_row("a")
    { emit_event("b") first % n } catch { Gone => 5 }
  } catch { Fault => 6 }
}

fn counted(names: stream<str>) -> int {
  var count = 0
  for name in names { count += name.len() }
  count
}

fn reads(names: stream<str>) -> int { counted(names) catch _ => 0 }
"#,
        &[
            run("sends(\"abc\")", "int", "3"),
            run("emits(\"abc\")", "int", "3"),
            run("enqueues(\"abc\")", "int", "3"),
            run("publishes(\"abc\")", "int", "3"),
            run("pure(0)", "int", "0"),
            run("asleep(0)", "int", "0"),
            run("asks(\"a\")", "str", "a"),
            run("arms(3)", "int", "1"),
            fails("arms(0)", "int", "fault division_by_zero", &["arms:17:19"]),
            run("left(9)", "int", "6"),
            run("left(2)", "int", "1"),
            run("left(1)", "int", "0"),
            run("left(0)", "int", "100"),
            run("two(0)", "int", "6"),
        ],
    ),
    case(
        "deferred",
        r#"error Gone -> 410

error Late -> 503

fn told(text: str) -> str { log.info(text) text }

fn failing(text: str) -> str { log.info(text) throw Gone() }

fn late(text: str) -> str { log.info(text) throw Late() }

fn in_turn(n: int) -> int {
  defer log.info("a")
  if n == 1 { return 1 }
  defer log.info("b")
  if n == 2 { throw Gone() }
  defer { log.info("c") log.info("d") }
  10 % n
}

fn result_first(xs: [int]) -> [int] {
  var own = xs
  defer own.push(3)
  defer log.info("{own.len()}")
  own.push(2)
  own
}

fn assigned(n: int) -> int {
  var count = n
  defer log.info("{count}")
  defer { count = count * 2 }
  count += 1
  count
}

fn first_fails(n: int) -> str {
  defer late("a")
  defer failing("b")
  defer told("c")
  if n == 0 { throw Late() }
  told("{10 % n}")
}

fn only_one_fails(n: int) -> str {
  let text = "{n}"
  defer told("a")
  defer failing("b")
  text + "x"
}

fn through_a_catch(n: int) -> int {
  let found = { if n == 1 { return 5 } 10 % n } catch { Gone => 6, Fault => 7 }
  defer failing("a")
  let more = { if n == 2 { return 8 } n } catch { Gone => 9 }
  found + more
}

fn in_a_lambda(n: int) -> int {
  let inner = () => { defer log.info("inner") n + 1 }
  defer log.info("outer")
  inner()
}

fn of_nothing(n: int) {
  defer log.info("a")
  if n == 0 { return }
  log.info("b")
}

fn in_a_branch(n: int) -> int {
  defer log.info("a")
  parallel {
    let x = { defer log.info("b") 10 % n }
    let y = 2
  }
  x + y
}
"#,
        &[
            run("in_turn(3)", "int", "1").says(&["c", "d", "b", "a"]),
            run("in_turn(1)", "int", "1").says(&["a"]),
            fails("in_turn(2)", "int", "error Gone", &["in_turn:14:14"]).says(&["b", "a"]),
            fails(
                "in_turn(0)",
                "int",
                "fault division_by_zero",
                &["in_turn:16:2"],
            )
            .says(&["c", "d", "b", "a"]),
            run("result_first([1]).len()", "int", "2").says(&["2"]),
            run("assigned(3)", "int", "4").says(&["8"]),
            fails(
                "first_fails(3)",
                "str",
                "error Gone",
                &["failing:6:46", "first_fails:37:8"],
            )
            .says(&["1", "c", "b", "a"])
            .logs(&["error Late at late:8:43, first_fails:36:8"]),
            fails(
                "first_fails(0)",
                "str",
                "error Late",
                &["first_fails:39:14"],
            )
            .says(&["c", "b", "a"])
            .logs(&[
                "error Gone at failing:6:46, first_fails:37:8",
                "error Late at late:8:43, first_fails:36:8",
            ]),
            fails(
                "only_one_fails(3)",
                "str",
                "error Gone",
                &["failing:6:46", "only_one_fails:46:8"],
            )
            .says(&["b", "a"])
            .logs(&[]),
            run("through_a_catch(1)", "int", "5").says(&[]),
            fails(
                "through_a_catch(2)",
                "int",
                "error Gone",
                &["failing:6:46", "through_a_catch:52:8"],
            ),
            fails(
                "through_a_catch(0)",
                "int",
                "error Gone",
                &["failing:6:46", "through_a_catch:52:8"],
            ),
            run("in_a_lambda(1)", "int", "2").says(&["inner", "outer"]),
            run("of_nothing(0)", "void", "nothing").says(&["a"]),
            run("of_nothing(1)", "void", "nothing").says(&["b", "a"]),
            run("in_a_branch(3)", "int", "3").says(&["b", "a"]),
            fails(
                "in_a_branch(0)",
                "int",
                "fault division_by_zero",
                &["in_a_branch:71:2"],
            )
            .says(&["b", "a"]),
        ],
    ),
    case(
        "deferred_often",
        r#"error Gone -> 410

fn failing(text: str) -> str { log.info(text) throw Gone() }

fn in_a_branch(n: int) -> int {
  defer log.info("first")
  if n > 1 { defer log.info("branch {n}") } else { log.info("none") }
  defer log.info("last")
  10 % n
}

fn in_a_loop(xs: [str], stop: int) -> int {
  for x in xs {
    for i in 1..2 {
      if i == stop { continue }
      defer log.info("{x}{i}")
    }
    if x == "b" { break }
  }
  xs.len()
}

fn left_from_inside(xs: [str]) -> str {
  for x in xs {
    defer log.info("a {x}")
    defer log.info("b {x}")
    if x == "b" { return x }
    if x == "c" { throw Gone() }
  }
  "none"
}

fn some_fail(xs: [str]) -> int {
  for x in xs {
    defer { if x == "b" { failing(x) } else { log.info(x) } }
  }
  log.info("ends")
  xs.len()
}

fn in_an_operand(n: int) -> int {
  let found = {
    defer log.info("of the operand")
    10 % n
  } catch { Fault => { log.info("caught") 0 } }
  log.info("behind")
  found
}

fn passes_its_catch(n: int) -> str {
  let found = { defer failing("a") "{n}" } catch { Gone => "caught" }
  log.info(found)
  found
}

fn in_no_block(n: int) -> int { if n > 0 { defer log.info("a") n } else { 0 } }

fn by_value(xs: [int]) -> int {
  let made = xs.map((x) => { defer log.info("{x}") x + 1 })
  made.len()
}

fn in_an_arm(n: int) -> int {
  10 % n catch { Fault(name) => { defer log.info(name) 1 } }
}

fn while_it_holds(n: int) -> int {
  var left = n
  while left > 0 {
    let now = left
    defer log.info("{now}")
    left -= 1
  }
  left
}
"#,
        &[
            run("in_a_branch(3)", "int", "1").says(&["last", "branch 3", "first"]),
            run("in_a_branch(1)", "int", "0").says(&["none", "last", "first"]),
            fails(
                "in_a_branch(0)",
                "int",
                "fault division_by_zero",
                &["in_a_branch:8:2"],
            )
            .says(&["none", "last", "first"]),
            run("in_a_loop([\"a\", \"b\", \"c\"], 0)", "int", "3").says(&["b2", "b1", "a2", "a1"]),
            run("in_a_loop([\"a\", \"b\"], 1)", "int", "2").says(&["b2", "a2"]),
            run("in_a_loop([], 1)", "int", "0").says(&[]),
            run("left_from_inside([\"a\", \"b\"])", "str", "b").says(&["b b", "a b", "b a", "a a"]),
            fails(
                "left_from_inside([\"a\", \"c\"])",
                "str",
                "error Gone",
                &["left_from_inside:27:18"],
            )
            .says(&["b c", "a c", "b a", "a a"]),
            run("left_from_inside([])", "str", "none").says(&[]),
            run("some_fail([\"a\", \"c\"])", "int", "2").says(&["ends", "c", "a"]),
            fails(
                "some_fail([\"a\", \"b\", \"c\", \"b\", \"d\"])",
                "int",
                "error Gone",
                &["failing:2:46", "some_fail:34:26"],
            )
            .says(&["ends", "d", "b", "c", "b", "a"])
            .logs(&["error Gone at failing:2:46, some_fail:34:26"]),
            run("in_an_operand(3)", "int", "1").says(&["behind", "of the operand"]),
            run("in_an_operand(0)", "int", "0").says(&["caught", "behind", "of the operand"]),
            fails(
                "passes_its_catch(3)",
                "str",
                "error Gone",
                &["failing:2:46", "passes_its_catch:50:22"],
            )
            .says(&["3", "a"]),
            run("in_no_block(1)", "int", "1").says(&["a"]),
            run("by_value([1, 2])", "int", "2").says(&["1", "2"]),
            run("in_an_arm(0)", "int", "1").says(&["division_by_zero"]),
            run("while_it_holds(3)", "int", "0").says(&["1", "2", "3"]),
        ],
    ),
    case(
        "deferred_variables",
        r#"error Gone -> 410

fn checked(n: int) -> int { if n == 3 { throw Gone() } 100 % (n - 4) }

fn of_a_scope(xs: [int], stop: int) -> int {
  for x in xs {
    var n = x
    defer log.info("{n}")
    n *= 10
    if x == stop { return n }
    checked(x)
    n += 1
    if x == 6 { break }
  }
  0
}

fn caught_outside(x: int) -> int {
  let found = {
    var n = x
    defer log.info("{n}")
    n *= 10
    checked(x)
  } catch { Gone => 1, Fault => 2 }
  log.info("behind")
  found
}

fn assigned(xs: [str]) -> int {
  for x in xs {
    var text = x
    defer log.info("first {text}")
    defer { text = text + "!" log.info("second {text}") }
    defer log.info("third {text}")
    text += x
  }
  xs.len()
}

fn grows(n: int) -> int {
  if n > 0 {
    var xs = [1]
    defer log.info("{xs.len()}")
    defer xs.push(9)
    for i in 1..n { xs.push(i) }
    xs[0] = 7
  }
  n
}

fn or_null(name: str?) -> int {
  if name != "x" {
    var last = name
    defer { log.info(last ?? "none") last = null }
    if last == "a" { last = "b" } else { last = null }
  }
  1
}

fn changed_and_failed(n: int) -> int {
  if n > 0 {
    var text = "a"
    defer log.info(text)
    defer { text += "b" throw Gone() }
    text += "c"
  }
  n
}

fn of_two_scopes(n: int) -> int {
  for i in 1..n {
    var outer = i
    for k in 1..2 {
      var inner = k
      defer log.info("{outer} {inner}")
      inner += outer
      if k == 2 { continue }
      inner *= 100
    }
    outer *= 10
  }
  n
}
"#,
        &[
            run("of_a_scope([1, 2], 0)", "int", "0").says(&["21", "11"]),
            run("of_a_scope([1, 2], 2)", "int", "20").says(&["20", "11"]),
            run("of_a_scope([1, 6, 8], 0)", "int", "0").says(&["61", "11"]),
            fails(
                "of_a_scope([1, 3], 0)",
                "int",
                "error Gone",
                &["checked:2:40", "of_a_scope:10:4"],
            )
            .says(&["30", "11"]),
            fails(
                "of_a_scope([1, 4], 0)",
                "int",
                "fault division_by_zero",
                &["checked:2:55", "of_a_scope:10:4"],
            )
            .says(&["40", "11"]),
            run("caught_outside(1)", "int", "1").says(&["behind", "10"]),
            run("caught_outside(3)", "int", "1").says(&["behind", "30"]),
            run("caught_outside(4)", "int", "2").says(&["behind", "40"]),
            run("assigned([\"a\", \"b\"])", "int", "2").says(&[
                "third bb",
                "second bb!",
                "first bb!",
                "third aa",
                "second aa!",
                "first aa!",
            ]),
            run("grows(3)", "int", "3").says(&["5"]),
            run("grows(0)", "int", "0").says(&[]),
            run("or_null(\"a\")", "int", "1").says(&["b"]),
            run("or_null(null)", "int", "1").says(&["none"]),
            fails(
                "changed_and_failed(1)",
                "int",
                "error Gone",
                &["changed_and_failed:63:24"],
            )
            .says(&["acb"]),
            run("of_two_scopes(2)", "int", "2").says(&["20 4", "20 300", "10 3", "10 200"]),
        ],
    ),
    case(
        "deferred_and_shared",
        r#"error Gone -> 410

fn checked(n: int) -> int { if n == 3 { throw Gone() } n }

fn a_list(n: int) -> int {
  let xs = if n > 0 {
    var made = [n]
    defer { log.info("{made.len()} {made[0]}") made.push(5) }
    made.push(7)
    made
  } else { [1, 2, 3] }
  log.info("{xs.len()}")
  xs[0]
}

fn a_part(n: int) -> str {
  let xs = if n > 0 {
    var rows = [["a"], ["b", "c"]]
    defer log.info("{rows.len()} {rows[0].len()}")
    rows[0] = ["d", "e", "f"]
    rows[0]
  } else { ["x", "y"] }
  xs[1]
}

fn a_text(n: int) -> str {
  if n > 0 {
    var text = "a"
    defer { text += "z" log.info(text) }
    text += "b"
    if n == 1 { return text }
    text += "c"
  }
  "none"
}

fn or_null(name: str?) -> str {
  let found = if name != "x" {
    var last = name
    defer { log.info(last ?? "none") last = "never" }
    if last == "a" { last = "b" }
    last
  } else { "y" }
  found ?? "null"
}

fn a_number(n: int) -> int {
  let found = {
    var at = n
    defer { log.info("{at}") at = 0 }
    at += 1
    checked(at)
    at
  } catch { Gone => 100 }
  log.info("behind")
  found
}

fn of_an_arm(n: int) -> str {
  let found = match n {
    1 => { var text = "m" defer log.info(text) text += "n" text }
    _ => "none"
  }
  log.info("behind")
  found
}

fn by_a_lambda(xs: [str]) -> int {
  for x in xs {
    var text = x
    defer { let say = () => log.info("{x} {text}") say() }
    text += "!"
  }
  xs.len()
}

fn two_deep(xs: [str]) -> int {
  for x in xs {
    var text = x
    defer { for i in 1..2 { defer log.info("{x} {text} {i}") } }
    text += "!"
  }
  xs.len()
}
"#,
        &[
            run("a_list(4)", "int", "4").says(&["2", "2 4"]),
            run("a_list(0)", "int", "1").says(&["3"]),
            run("a_part(1)", "str", "e").says(&["2 3"]),
            run("a_text(1)", "str", "ab").says(&["abz"]),
            run("a_text(2)", "str", "none").says(&["abcz"]),
            run("or_null(\"a\")", "str", "b").says(&["b"]),
            run("or_null(null)", "str", "null").says(&["none"]),
            run("or_null(\"x\")", "str", "y").says(&[]),
            run("a_number(1)", "int", "2").says(&["behind", "2"]),
            run("a_number(2)", "int", "100").says(&["behind", "3"]),
            run("of_an_arm(1)", "str", "mn").says(&["behind", "mn"]),
            run("of_an_arm(2)", "str", "none").says(&["behind"]),
            run("by_a_lambda([\"a\", \"b\"])", "int", "2").says(&["b b!", "a a!"]),
            run("two_deep([\"a\", \"b\"])", "int", "2")
                .says(&["b b! 2", "b b! 1", "a a! 2", "a a! 1"]),
        ],
    ),
    case(
        "deferred_in_deferred",
        r#"error Gone -> 410

error Late -> 503

fn failing(text: str) -> str { log.info(text) throw Gone() }

fn in_turn(n: int) -> int {
  defer log.info("a")
  defer {
    defer log.info("b")
    log.info("c")
    defer log.info("d")
    log.info("e")
  }
  10 % n
}

fn fails_inside(n: int) -> int {
  defer log.info("a")
  defer {
    defer failing("b")
    defer { throw Late() }
    log.info("{10 % n}")
  }
  n
}

fn in_loops(xs: [int]) -> int {
  for x in xs {
    var n = x
    defer {
      for i in 1..x {
        var inner = i
        defer log.info("{n} {inner}")
        inner *= 10
        n += 1
      }
    }
    defer log.info("before {n}")
    n *= 100
  }
  xs.len()
}

fn no_block(n: int) -> int {
  defer if n > 1 { defer log.info("a") log.info("b") }
  n
}

fn three(n: int) -> int {
  defer { defer { defer log.info("a") log.info("b") } log.info("c") }
  n
}

fn caught_inside(n: int) -> int {
  defer {
    let ends = { defer log.info("a") failing("b") } catch _ => "caught"
    log.info(ends)
  }
  n
}
"#,
        &[
            run("in_turn(3)", "int", "1").says(&["c", "e", "d", "b", "a"]),
            fails(
                "in_turn(0)",
                "int",
                "fault division_by_zero",
                &["in_turn:14:2"],
            )
            .says(&["c", "e", "d", "b", "a"]),
            fails(
                "fails_inside(3)",
                "int",
                "error Late",
                &["fails_inside:21:12"],
            )
            .says(&["1", "b", "a"])
            .logs(&["error Gone at failing:4:46, fails_inside:20:10"]),
            fails(
                "fails_inside(0)",
                "int",
                "fault division_by_zero",
                &["fails_inside:22:15"],
            )
            .says(&["b", "a"])
            .logs(&[
                "error Late at fails_inside:21:12",
                "error Gone at failing:4:46, fails_inside:20:10",
            ]),
            run("in_loops([1, 2])", "int", "2").says(&[
                "before 200",
                "202 20",
                "202 10",
                "before 100",
                "101 10",
            ]),
            run("no_block(2)", "int", "2").says(&["b", "a"]),
            run("no_block(1)", "int", "1").says(&[]),
            run("three(1)", "int", "1").says(&["c", "b", "a"]),
            run("caught_inside(1)", "int", "1").says(&["b", "caught", "a"]),
        ],
    ),
    case(
        "all_of_it",
        r#"error Gone -> 410

fn a() { log.info("a") }

fn b(n: int) { log.info("b {n}") }

fn risky(n: int) -> bool {
  if n == 30 { throw Gone() }
  100 % (n - 40) > 50
}

fn f(xs: [int]) -> int {
  defer a()
  for x in xs {
    var n = x
    defer b(n)
    n *= 10
    let ends = risky(n) catch { Gone => false }
    if ends { return n }
  }
  0
}
"#,
        &[
            run("f([1, 2])", "int", "0").says(&["b 20", "b 10", "a"]),
            run("f([3, 1])", "int", "0").says(&["b 10", "b 30", "a"]),
            run("f([1, 11, 2])", "int", "0").says(&["b 20", "b 110", "b 10", "a"]),
            fails(
                "f([1, 4])",
                "int",
                "fault division_by_zero",
                &["risky:8:2", "f:17:15"],
            )
            .says(&["b 40", "b 10", "a"]),
        ],
    ),
];
