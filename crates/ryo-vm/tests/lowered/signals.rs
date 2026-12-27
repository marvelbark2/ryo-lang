//! Signals, and what runs while they unwind (§9.6): each row of failures in
//! deferred code that has one, by a timeout and by a mark that ends with one.

use std::sync::LazyLock;

use ryo_ir::image::Image;
use ryo_rt::abi::SignalKind;
use ryo_rt::abi::testing::MarkOp;

use crate::on_task::{MarkEnd, Setup, ms};
use crate::savepoints::{image_of, with_marks};

const TEXT: &str = r#"error Gone -> 410

error Late -> 503

fn failing(text: str) -> str { log.info(text) throw Gone() }

fn slow(text: str) { log.info(text) wait() log.info("no") }

fn wait() -> int { { write_row("a") pause(100ms) 1 } catch { Fault => 2, _ => 3 } }

fn an_error() -> int {
  defer log.info("last")
  defer slow("first")
  throw Late()
}

fn a_fault() -> int {
  defer log.info("last")
  defer slow("first")
  10 % (wait_not() - 1)
}

fn wait_not() -> int { 1 }

fn a_signal() -> int {
  defer log.info("last")
  defer failing("first")
  wait()
}

fn signal_first() -> int {
  defer log.info("last")
  defer failing("second")
  defer slow("first")
  1
}

fn signal_last() -> int {
  defer log.info("last")
  defer slow("second")
  defer failing("first")
  1
}

fn error_in_a_loop() -> int {
  for i in 1..3 { defer { if i == 2 { slow("two") } else { log.info("{i}") } } }
  throw Late()
}

fn signal_in_a_loop() -> int {
  for i in 1..3 {
    var n = i
    defer { if n == 20 { failing("two") } else { log.info("{n}") } }
    n *= 10
    if i == 3 { wait() }
  }
  1
}

fn signal_first_in_a_loop() -> int {
  for i in 1..4 {
    defer { if i == 3 { slow("three") } else if i == 2 { failing("two") } else { log.info("{i}") } }
  }
  1
}

fn signal_last_in_a_loop() -> int {
  for i in 1..4 {
    defer { if i == 2 { slow("two") } else if i == 3 { failing("three") } else { log.info("{i}") } }
  }
  1
}

fn signal_first_inside() -> int {
  defer log.info("last")
  defer { defer log.info("third") defer failing("second") slow("first") }
  1
}

fn signal_last_inside() -> int {
  defer log.info("last")
  defer { defer log.info("third") defer slow("second") failing("first") }
  1
}

fn error_and_signal_inside() -> int {
  defer { defer log.info("third") defer slow("second") failing("first") }
  throw Late()
}

fn held_back() -> int {
  defer log.info("last")
  defer { pause(100ms) log.info("first") }
  wait()
}

fn passes_all() -> int {
  let found = { defer log.info("a") wait() } catch { Gone => 1, Fault => 2, _ => 3 }
  log.info("no")
  found
}

fn cancelled() -> int {
  {
    parallel {
      let a = {
        defer failing("last")
        for i in 1..2 {
          var n = i
          defer { log.info("{n}") n += 1 }
          defer log.info("{n}")
          n *= 10
          if i == 2 { wait() }
        }
        1
      }
      let b = { pause(10ms) failing("b") }
    }
    a
  } catch { Gone => 7 }
}
"#;

/// Lowered once for all tests: under Miri that takes far longer than the runs.
static IMAGE: LazyLock<Image> = LazyLock::new(|| image_of("signals", TEXT));

fn by_timeout() -> Setup {
    Setup {
        timeout: Some(ms(50)),
        ..Setup::default()
    }
}

#[test]
fn a_signal_goes_on_before_all_else() {
    let gone = "error Gone at failing:4:46";
    let late = "error Late at";
    // The function, what it says, and what is logged, in order.
    let all: [(&str, &[&str], &[&str]); 13] = [
        ("an_error", &["first", "last"], &[late]),
        (
            "a_fault",
            &["first", "last"],
            &["fault division_by_zero at"],
        ),
        ("a_signal", &["first", "last"], &[gone]),
        ("signal_first", &["first", "second", "last"], &[gone]),
        ("signal_last", &["first", "second", "last"], &[gone]),
        ("error_in_a_loop", &["3", "two", "1"], &[late]),
        ("signal_in_a_loop", &["30", "two", "10"], &[gone]),
        (
            "signal_first_in_a_loop",
            &["4", "three", "two", "1"],
            &[gone],
        ),
        (
            "signal_last_in_a_loop",
            &["4", "three", "two", "1"],
            &[gone],
        ),
        (
            "signal_first_inside",
            &["first", "second", "third", "last"],
            &[gone],
        ),
        (
            "signal_last_inside",
            &["first", "second", "third", "last"],
            &[gone],
        ),
        (
            "error_and_signal_inside",
            &["first", "second", "third"],
            &[gone, late],
        ),
        ("held_back", &["first", "last"], &[]),
    ];
    let by_mark = |end| Setup {
        marks: Some(vec![end]),
        ..Setup::default()
    };
    let (op, kind) = (MarkOp::Mark, SignalKind::Retry);
    let setups = [
        (by_timeout(), "signal Deadline"),
        (by_mark(MarkEnd::Signal(op, kind)), "signal Retry"),
        (by_mark(MarkEnd::LateSignal(op, kind)), "signal Retry"),
    ];
    let mut wrong = Vec::new();
    for (row, (name, said, logged)) in all.into_iter().enumerate() {
        for (column, (setup, end)) in setups.iter().enumerate() {
            // Miri has time for each function once and for each setup some times.
            if cfg!(miri) && (row + column) % setups.len() != 0 {
                continue;
            }
            let (out, _, _) = with_marks(&IMAGE, name, setup);
            let mut both = out.logged.iter().zip(logged);
            let is_logged = out.logged.len() == logged.len()
                && both.all(|(own, wanted)| own.starts_with(wanted));
            if out.end != *end || out.said != said || !is_logged {
                wrong.push(format!("{name} with {end}: {out:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn no_arm_takes_a_signal() {
    let (out, seen, open) = with_marks(&IMAGE, "passes_all", &by_timeout());
    assert_eq!(
        (&*out.end, &*out.said),
        ("signal Deadline", &["a".to_owned()][..])
    );
    // Nobody ends the two marks: what is around them does.
    assert_eq!(
        (seen, open),
        (vec!["mark 1".to_owned(), "mark 2".into(), "kept".into()], 2)
    );
}

/// The other branch has failed while this one waits, in an operand with a mark.
#[test]
fn a_branch_that_is_cancelled_runs_what_it_has_registered() {
    let (out, seen, open) = with_marks(&IMAGE, "cancelled", &Setup::default());
    assert_eq!(out.end, "7", "{out:?}");
    assert_eq!(out.said, ["b", "20", "20", "10", "10", "last"]);
    let [logged] = &out.logged[..] else {
        panic!("{:?}", out.logged);
    };
    assert!(logged.starts_with("error Gone at failing:4:46, cancelled.lambda"));
    let events = ["mark 1", "mark 2", "kept", "back to 1, 1 gone"];
    assert_eq!(seen, events);
    assert_eq!(open, 0);
}
