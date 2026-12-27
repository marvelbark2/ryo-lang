//! The marks of a `catch`, against effects that write down all that is asked of
//! them. What stands here for a statement, an event, a job or a message is a
//! native that records one thing.

use std::sync::LazyLock;

use ryo_ir::image::Image;
use ryo_rt::abi::testing::{EffectEvent, MarkOp, TestEnd};
use ryo_rt::abi::{Fault, FaultKind};

use crate::cases::function;
use crate::natives::NATIVES;
use crate::on_task::{MarkEnd, Out, RECORDS, Setup, World};
use crate::programs;

/// Lowers a program that lacks nothing.
pub fn image_of(name: &'static str, text: &str) -> Image {
    let (image, missing) = programs::lower(&programs::program(name, text)).expect("an image");
    assert_eq!(missing, [], "{name}");
    let image = image.finish().expect("an image");
    ryo_ir::verify::verify(&image).expect("it holds");
    image
}

/// What a turn has asked of its effects, in short, and the marks that are open at
/// its end.
fn told(world: &World) -> (Vec<String>, usize) {
    let seen = world.effects.borrow();
    let short = |event: &EffectEvent| match event {
        EffectEvent::Mark(n) => format!("mark {n}"),
        EffectEvent::Release(n) => format!("release {n}"),
        EffectEvent::RollBack { mark, dropped } => format!("back to {mark}, {dropped} gone"),
        EffectEvent::Kept(_) => "kept".to_owned(),
        other => panic!("{other:?}"),
    };
    (seen.events.iter().map(short).collect(), seen.open.len())
}

/// Calls a function without parameters in a turn with a transaction.
pub fn with_marks(image: &Image, name: &str, setup: &Setup) -> (Out, Vec<String>, usize) {
    let func = function(image, name);
    let world = World::with_natives(image.clone(), func, &[], &[&RECORDS, &NATIVES]);
    let mut setup = setup.clone();
    setup.marks.get_or_insert_default();
    let out = world.run(&world.sim(), &setup);
    let (depth, objects) = world.left.get();
    let is_error = out.end.starts_with("error ");
    assert!(
        depth == 0 && (objects == 0 || is_error),
        "{name} leaves something"
    );
    let (events, open) = told(&world);
    (out, events, open)
}

const TEXT: &str = r#"error Gone -> 410

error Late -> 503

fn risky(n: int) -> int {
  let count = write_row("a")
  if n == 1 { throw Gone() }
  count + 10 % n
}

fn caught(n: int) -> int {
  risky(n) catch { Gone => { log.info("the arm") 7 } }
}

fn taken() -> int { caught(3) }

fn failed() -> int { caught(1) }

fn faulty() -> int { caught(0) }

fn taken_further_out() -> int {
  { emit_event("b") caught(0) } catch { Fault => 8 }
}

fn in_each_arm() -> int {
  risky(1) catch { Gone => { risky(1) catch { Gone => write_row("c") } } }
}

fn left(stop: int) -> int {
  var sum = 0
  for i in 1..3 {
    let found = {
      let a = write_row("a")
      let b = { if i == stop { break } if i == stop + 1 { continue } emit_event("b") } catch _ => 0
      a + b
    } catch _ => 9
    sum += found
  }
  sum
}

fn left_by_break() -> int { left(2) }

fn left_by_continue() -> int { left(0) }

fn returns(n: int) -> int {
  defer write_row("deferred")
  {
    write_row("a")
    { if n == 1 { return 5 } emit_event("b") } catch { Gone => 1 }
  } catch _ => 0
}

fn left_by_return() -> int { returns(1) }

fn arm_returns() -> int {
  defer write_row("deferred")
  risky(1) catch { Gone => { return 6 } }
}

fn all_registered() -> int {
  let found = { defer write_row("deferred") risky(1) } catch { Gone => 4 }
  log.info("behind")
  found
}

fn around() -> int { { let own = caught(3) own + 1 } catch { Fault(name) => { log.info(name) 9 } } }

fn around_failed() -> int { caught(1) catch { Fault(name) => { log.info(name) 9 } } }
"#;

/// Lowered once for all tests: under Miri that takes far longer than the runs.
static MARKS: LazyLock<Image> = LazyLock::new(|| image_of("marks", TEXT));

fn case(name: &str, end: &str, events: &[&str], open: usize) {
    let (out, seen, left) = with_marks(&MARKS, name, &Setup::default());
    assert_eq!((&*out.end, left), (end, open), "{name}: {seen:?}");
    assert_eq!(seen, events, "{name}");
}

#[test]
fn a_mark_is_released_where_nothing_fails() {
    case("taken", "2", &["mark 1", "kept", "release 1"], 0);
}

#[test]
fn a_mark_is_rolled_back_to_before_the_arms() {
    case("failed", "7", &["mark 1", "kept", "back to 1, 1 gone"], 0);
    let events = ["mark 1", "kept", "back to 1, 1 gone", "mark 3", "kept"];
    let events = [&events[..], &["back to 3, 1 gone", "kept"]].concat();
    case("in_each_arm", "1", &events, 0);
}

#[test]
fn what_no_arm_takes_leaves_the_mark() {
    let end = "fault division_by_zero";
    case("faulty", end, &["mark 1", "kept"], 1);
    let events = ["mark 1", "kept", "mark 3", "kept", "back to 1, 2 gone"];
    case("taken_further_out", "8", &events, 0);
}

#[test]
fn a_mark_that_is_left_is_released() {
    let once = ["mark 1", "kept", "mark 3", "kept", "release 3", "release 1"];
    let left = ["mark 5", "kept", "mark 7", "release 7", "release 5"];
    case("left_by_break", "2", &[&once[..], &left].concat(), 0);
    let left = ["mark 1", "kept", "mark 3", "release 3", "release 1"];
    let more = ["mark 4", "kept", "mark 6", "kept", "release 6", "release 4"];
    let last = [
        "mark 8",
        "kept",
        "mark 10",
        "kept",
        "release 10",
        "release 8",
    ];
    case(
        "left_by_continue",
        "4",
        &[&left[..], &more, &last].concat(),
        0,
    );
}

/// Before what is deferred runs: that is no part of the operand.
#[test]
fn a_mark_that_a_return_leaves_is_released_first() {
    let events = ["mark 1", "kept", "mark 3", "release 3", "release 1", "kept"];
    case("left_by_return", "5", &events, 0);
    let events = ["mark 1", "kept", "back to 1, 1 gone", "kept"];
    case("arm_returns", "6", &events, 0);
    case("all_registered", "4", &events, 0);
}

/// Each of the three goes to the handler around the `catch` if it fails, at once
/// or after a wait.
#[test]
fn a_mark_that_fails_is_no_failure_of_the_operand() {
    let failed = "fault stored_data";
    let gone = "error Gone at risky:6:14, caught:11:2";
    let (mark, kept, back) = ("mark 1", "kept", "back to 1, 1 gone");
    let (inner, inner_kept) = (["mark 1", "mark 2"], ["mark 1", "mark 2", "kept"]);
    let (release, roll_back) = (MarkOp::Release, MarkOp::RollBack);
    type Row<'a> = (&'a str, MarkOp, usize, &'a str, &'a [&'a str], Vec<&'a str>);
    let all: [Row<'_>; 6] = [
        // The function, the operation, how many of it are fine before that, the
        // end, what is logged, and what the effects have seen.
        ("taken", MarkOp::Mark, 0, failed, &[], vec![mark]),
        (
            "taken",
            release,
            0,
            failed,
            &[],
            vec![mark, kept, "release 1"],
        ),
        (
            "failed",
            roll_back,
            0,
            failed,
            &[gone],
            vec![mark, kept, back],
        ),
        (
            "around",
            MarkOp::Mark,
            1,
            "9",
            &[],
            [&inner[..], &["back to 1, 0 gone"]].concat(),
        ),
        (
            "around",
            release,
            0,
            "9",
            &[],
            [&inner_kept[..], &["release 2", "back to 1, 1 gone"]].concat(),
        ),
        (
            "around_failed",
            roll_back,
            0,
            "9",
            &[gone],
            [&inner_kept[..], &["back to 2, 1 gone", "back to 1, 0 gone"]].concat(),
        ),
    ];
    for (name, op, fine, end, logged, events) in all {
        for late in [false, true] {
            let fault = Fault::new(FaultKind::StoredData, "planted");
            let planned = match late {
                true => TestEnd::WaitThenFail(fault),
                false => TestEnd::Fail(fault),
            };
            let mut marks = vec![MarkEnd::Plain(op, TestEnd::Done); fine];
            marks.push(MarkEnd::Plain(op, planned));
            let setup = Setup {
                marks: Some(marks),
                ..Setup::default()
            };
            let (out, seen, _) = with_marks(&MARKS, name, &setup);
            let what = format!("{name}, {op:?}, late: {late}");
            assert_eq!(out.end, end, "{what}: {seen:?}");
            assert_eq!(seen, events, "{what}");
            assert_eq!(out.logged, logged, "{what}");
        }
    }
}

/// Operands that send nothing, and some whose code does not say what they send.
const HIDDEN: &str = r#"error Gone -> 410

fn sleeps(n: int) -> int { { pause(1ms) 10 % n } catch { Fault => 1 } }

fn asks() -> str { fetch("a") catch { Late => "late" } }

fn makes() -> int {
  let send: (int) -> int = { (n: int) => n + write_row("a") } catch _ => { (n: int) => n }
  send(1)
}

fn divided(n: int) -> int { 10 % n }

fn divides(n: int) -> int { divided(n) catch { Fault => 1 } }

fn no_marks() -> str {
  "{sleeps(0)} {asks()} {makes()} {divides(0)}"
}

fn given(send: () -> int) -> int { send() catch _ => 5 }

fn runs(send: () -> int) -> int { send() }

fn goes_on(send: () -> int) -> int { runs(send) }

fn one_for_a_parameter() -> int { given(() => write_row("ab")) }

fn hidden(is_gone: bool) -> int {
  let send = () => { write_row("a") if is_gone { throw Gone() } 3 }
  goes_on(send) catch _ => 7
}

fn one_that_is_hidden() -> int { hidden(false) }

fn hidden_and_undone() -> int { hidden(true) }
"#;

#[test]
fn only_what_may_send_has_a_mark() {
    let image = image_of("hidden", HIDDEN);
    for (name, end, events) in [
        ("no_marks", "1 a 2 1", &["kept"][..]),
        ("one_for_a_parameter", "2", &["mark 1", "kept", "release 1"]),
        ("one_that_is_hidden", "3", &["mark 1", "kept", "release 1"]),
        (
            "hidden_and_undone",
            "7",
            &["mark 1", "kept", "back to 1, 1 gone"],
        ),
    ] {
        let (out, seen, open) = with_marks(&image, name, &Setup::default());
        assert_eq!((&*out.end, open), (end, 0), "{name}: {seen:?}");
        assert_eq!(seen, events, "{name}");
    }
}

/// The lambda that calls `send` is made in one function and called in another, and
/// no function of its type writes anything. So only what is known of all units
/// tells that the operand may write.
const ELSEWHERE: &str = r#"error Gone -> 410

type Later { run: () -> int }

fn wrapped(send: (str) -> int) -> Later { { run: () => send("abc") } }

fn runs_later(later: Later) -> int { later.run() }

fn made_elsewhere(later: Later) -> int { runs_later(later) catch _ => 8 }

fn one_in_a_lambda() -> int { made_elsewhere(wrapped((text) => write_row(text))) }

fn one_in_a_lambda_and_undone() -> int {
  made_elsewhere(wrapped((text) => { write_row(text) throw Gone() }))
}
"#;

#[test]
fn a_lambda_made_elsewhere_may_send() {
    let image = image_of("elsewhere", ELSEWHERE);
    for (name, end, last) in [
        ("one_in_a_lambda", "3", "release 1"),
        ("one_in_a_lambda_and_undone", "8", "back to 1, 1 gone"),
    ] {
        let (out, seen, open) = with_marks(&image, name, &Setup::default());
        assert_eq!((&*out.end, open), (end, 0), "{name}: {seen:?}");
        assert_eq!(seen, ["mark 1", "kept", last], "{name}");
    }
}
