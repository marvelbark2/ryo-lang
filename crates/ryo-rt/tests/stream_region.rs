//! Streams that nobody reads, and how they go: with their last count, or with
//! the region of their turn, which is still whole then. However many of them
//! hold one another, and whatever breaks, all of them go.

mod stream_support;
mod task_support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::task::{Context, Poll};

use ryo_rt::abi::{Failure, HeldFuture, Owned, SignalKind};
use ryo_rt::stream::{Producer, Read, Reader, Sender, Source, from_producer, from_source};
use ryo_rt::task::{Task, TurnEnd, TurnKind};
use stream_support::*;
use task_support::{ms, nothing_is_left};

/// Has a task for as long as it lives, and uses that and its region when it
/// goes.
struct Keeps<'t> {
    task: Task<'t>,
    name: &'static str,
    lines: Lines,
}

impl Drop for Keeps<'_> {
    fn drop(&mut self) {
        let before = held(&self.task).0;
        let made = text(&self.task, self.name);
        assert_eq!(held(&self.task).0, before + 1);
        self.lines.say(format!("{} goes", seen(&Ok(Some(made)))));
        assert_eq!(held(&self.task).0, before);
    }
}

impl Source for Keeps<'_> {
    fn poll_next<'r>(&mut self, _: &Task<'r>, _: &mut Context<'_>) -> Poll<Read<'r>>
    where
        Self: 'r,
    {
        unreachable!("nobody reads it")
    }
}

impl Producer for Keeps<'_> {
    fn run<'r>(self: Box<Self>, _: Task<'r>, _: Sender<'r>) -> HeldFuture<'r, ()>
    where
        Self: 'r,
    {
        unreachable!("nobody reads it")
    }
}

impl World {
    fn keeps<'r>(&self, task: &Task<'r>, name: &'static str) -> Keeps<'r> {
        Keeps {
            task: task.clone(),
            name,
            lines: self.lines.clone(),
        }
    }

    /// Leaves a stream over a source and one over a producer to the region.
    fn leaves_two(&self, task: &Task<'_>) {
        let ty = &task.descs()[self.ids.ints];
        let (a, b) = (self.keeps(task, "source"), self.keeps(task, "producer"));
        let source = task.with_cx(|cx| from_source(cx, ty, a)).unwrap();
        let producer = task.with_cx(|cx| from_producer(cx, ty, b)).unwrap();
        // The region frees the objects. Only the counts are not given back, as
        // in a frame that is dropped where it stands.
        std::mem::forget((source, producer));
    }
}

/// How a turn ends.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Ends {
    Well,
    Badly,
    Dropped,
}

/// What is left at the end of a turn goes while its region is in its place:
/// Rust code may have a task and use it even then.
#[test]
fn what_is_left_goes_before_its_region() {
    for ends in [Ends::Well, Ends::Badly, Ends::Dropped] {
        for inside in [false, true] {
            let w = World::new();
            let sim = w.sim();
            let body = async |task: &Task<'_>| {
                w.leaves_two(task);
                match ends {
                    Ends::Well => Ok(()),
                    Ends::Badly => Err(Failure::Signal(SignalKind::Cancel)),
                    Ends::Dropped => {
                        task.sleep(ms(50)).await;
                        unreachable!("it was dropped")
                    }
                }
            };
            let turn = sim.runtime().turn(TurnKind::Test);
            let turn = turn.run([], async |task: Task<'_>, []| {
                if !inside {
                    return body(&task).await;
                }
                let inner = task.inner_turn(TurnKind::Test);
                let end = inner.run([], async |task: Task<'_>, []| body(&task).await);
                let end = end.await;
                w.say("the turn inside is over");
                match end {
                    TurnEnd::Value(()) => Ok(()),
                    _ => Err(Failure::Signal(SignalKind::Cancel)),
                }
            });
            sim.block_on(async {
                if ends == Ends::Dropped {
                    let mut turn = Box::pin(turn);
                    let polled = std::future::poll_fn(|cx| Poll::Ready(turn.as_mut().poll(cx)));
                    assert!(polled.await.is_pending());
                } else {
                    let _ = turn.await;
                }
            });
            nothing_is_left(&sim);
            let mut expected = vec!["producer goes", "source goes"];
            if inside && ends != Ends::Dropped {
                expected.push("the turn inside is over");
            }
            assert_eq!(w.lines.take(), expected, "{ends:?}, inside: {inside}");
        }
    }
}

/// Says that it goes, and panics then if it is told to.
struct Goes(&'static str, Lines, bool);

impl Drop for Goes {
    fn drop(&mut self) {
        self.1.say(format!("{} goes", self.0));
        assert!(!self.2, "a source that panics as it goes");
    }
}

impl Source for Goes {
    fn poll_next<'r>(&mut self, _: &Task<'r>, _: &mut Context<'_>) -> Poll<Read<'r>>
    where
        Self: 'r,
    {
        Poll::Ready(Ok(None))
    }
}

/// One that panics at the end of the region is logged, and the others go all
/// the same.
#[test]
fn one_that_panics_with_the_region_is_logged() {
    let w = World::new();
    let sim = w.sim();
    let turn = sim.runtime().turn(TurnKind::Test);
    let turn = turn.run([], async |task: Task<'_>, []| {
        for (name, panics) in [("a", false), ("b", true), ("c", true), ("d", false)] {
            let s = w.source(&task, Goes(name, w.lines.clone(), panics));
            std::mem::forget(s);
        }
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    nothing_is_left(&sim);
    let expected = [
        "d goes",
        "c goes",
        "b goes",
        "a goes",
        "logged fault internal: a source that panics as it goes",
    ];
    assert_eq!(w.lines.take(), expected);
}

/// How the last count of a stream goes.
#[derive(Clone, Copy, Debug)]
enum Way {
    Count,
    Reader,
    Region,
}

/// Any number of streams, each captured by the block of the next, go on the
/// stack of a test's thread.
#[test]
fn a_long_chain_of_captures_goes() {
    let length = if cfg!(miri) { 30 } else { 100_000 };
    for way in [Way::Count, Way::Reader, Way::Region] {
        let w = World::new();
        let block = w.code(|_, _| unreachable!("nobody reads it"));
        let sim = w.sim();
        let turn = sim.runtime().turn(TurnKind::Test);
        let turn = turn.run([], async |task: Task<'_>, []| {
            let before = held(&task);
            let mut s = w.source(&task, Goes("the first", w.lines.clone(), false));
            for _ in 0..length {
                let over = w.closure(&task, w.ids.block_over, block, vec![s]);
                s = w.stream_of(&task, &over);
            }
            assert_eq!(held(&task).1, before.1 + length + 1);
            match way {
                Way::Count => drop(s),
                Way::Reader => drop(Reader::open(s)),
                Way::Region => {
                    std::mem::forget(s);
                    return Ok(());
                }
            }
            assert_eq!(held(&task), before);
            Ok(())
        });
        assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
        assert_eq!(w.lines.take(), ["the first goes"], "{way:?}");
    }
}

/// A `merge` of two streams, each captured by a block.
fn over_two<'r>(w: &World, task: &Task<'r>, [a, b]: [Owned<'r>; 2]) -> Owned<'r> {
    let block = w.code(|_, _| unreachable!("nobody reads it"));
    let over = |s| {
        let over = w.closure(task, w.ids.block_over, block, vec![s]);
        w.stream_of(task, &over)
    };
    w.merge(task, &over(a), &over(b)).unwrap()
}

/// One that panics as it goes keeps none of the others, and whoever gave the
/// last count is told of it.
#[test]
fn one_that_panics_does_not_keep_the_others() {
    let w = World::new();
    w.done(async |task| {
        let goes = |name, panics| w.source(task, Goes(name, w.lines.clone(), panics));
        for bad in [["a"].as_slice(), &["b"], &["c"], &["d"], &["a", "d"]] {
            let one = |name| goes(name, bad.contains(&name));
            let left = over_two(&w, task, [one("a"), one("b")]);
            let right = over_two(&w, task, [one("c"), one("d")]);
            let all = over_two(&w, task, [left, right]);
            assert!(catch_unwind(AssertUnwindSafe(|| drop(all))).is_err());
            let mut lines = w.lines.take();
            lines.sort_unstable();
            assert_eq!(lines, ["a goes", "b goes", "c goes", "d goes"], "{bad:?}");
        }
        // What came before does not matter to the next.
        drop(over_two(&w, task, [goes("e", false), goes("f", false)]));
        assert_eq!(w.lines.take().len(), 2);
        Ok(())
    });
}

/// Is thrown, and throws again when it is dropped.
struct ThrowsAgain;

impl Drop for ThrowsAgain {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            panic!("what was thrown panics");
        }
    }
}

/// Says that it goes, and throws that.
struct Throws(&'static str, Lines);

impl Drop for Throws {
    fn drop(&mut self) {
        self.1.say(format!("{} goes", self.0));
        std::panic::panic_any(ThrowsAgain);
    }
}

impl Source for Throws {
    fn poll_next<'r>(&mut self, _: &Task<'r>, _: &mut Context<'_>) -> Poll<Read<'r>>
    where
        Self: 'r,
    {
        Poll::Ready(Ok(None))
    }
}

/// Nor does one whose panic panics itself when that is dropped. The first panic
/// is the one that is told, and later streams of the region go as ever.
#[test]
fn a_panic_that_panics_does_not_keep_the_others() {
    let w = World::new();
    w.done(async |task| {
        for _ in 0..2 {
            let block = w.code(|_, _| unreachable!("nobody reads it"));
            let over = |s| {
                let over = w.closure(task, w.ids.block_over, block, vec![s]);
                w.stream_of(task, &over)
            };
            // The last one is closed first.
            let last = over(w.source(task, Goes("c", w.lines.clone(), true)));
            let middle = over(w.source(task, Throws("b", w.lines.clone())));
            let first = over(w.source(task, w.keeps(task, "a")));
            let s = w.merge(task, &first, &middle).unwrap();
            let s = w.merge(task, &s, &last).unwrap();
            drop([first, middle, last]);
            let thrown = catch_unwind(AssertUnwindSafe(|| drop(s))).unwrap_err();
            let said = thrown.downcast_ref::<&str>();
            assert_eq!(said, Some(&"a source that panics as it goes"));
            assert_eq!(w.lines.take(), ["c goes", "b goes", "a goes"]);
            // None is left for later.
            drop(w.source(task, Goes("d", w.lines.clone(), false)));
            assert_eq!(w.lines.take(), ["d goes"]);
        }
        Ok(())
    });
}

/// Both sides of a `merge` can panic as they go, whichever way they do.
#[test]
fn both_sides_of_a_merge_can_panic() {
    for way in [Way::Count, Way::Reader, Way::Region] {
        let w = World::new();
        let sim = w.sim();
        let turn = sim.runtime().turn(TurnKind::Test);
        let turn = turn.run([], async |task: Task<'_>, []| {
            let goes = |name, panics| w.source(&task, Goes(name, w.lines.clone(), panics));
            let throws = w.source(&task, Throws("c", w.lines.clone()));
            let s = w.merge(&task, &goes("a", true), &goes("b", true)).unwrap();
            let s = w.merge(&task, &s, &throws).unwrap();
            let s = w.merge(&task, &s, &goes("d", false)).unwrap();
            match way {
                Way::Count => {
                    let thrown = catch_unwind(AssertUnwindSafe(|| drop(s))).unwrap_err();
                    let said = thrown.downcast_ref::<&str>();
                    assert_eq!(said, Some(&"a source that panics as it goes"));
                }
                Way::Reader => {
                    // It reads another first, so these are still open when it
                    // goes, and it has a task then, which logs the panic.
                    let s = w.merge(&task, &w.source(&task, Counts(1)), &s).unwrap();
                    let mut reader = Reader::open(s);
                    assert_eq!(seen(&reader.read(&task).await), "1");
                    assert!(w.lines.take().is_empty());
                }
                Way::Region => std::mem::forget(s),
            }
            Ok(())
        });
        assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
        nothing_is_left(&sim);
        let mut lines = w.lines.take();
        let logged = lines
            .iter()
            .filter(|line| line.starts_with("logged"))
            .count();
        lines.retain(|line| !line.starts_with("logged"));
        lines.sort_unstable();
        assert_eq!(lines, ["a goes", "b goes", "c goes", "d goes"], "{way:?}");
        assert_eq!(logged > 0, !matches!(way, Way::Count), "{way:?}");
    }
}

/// At the end of the region, too, all of them go, and no panic leaves the turn.
#[test]
fn a_panic_that_panics_with_the_region_does_not_leave_the_turn() {
    let w = World::new();
    let sim = w.sim();
    let turn = sim.runtime().turn(TurnKind::Test);
    let turn = turn.run([], async |task: Task<'_>, []| {
        std::mem::forget(w.source(&task, w.keeps(&task, "a")));
        for (name, throws) in [("b", true), ("c", false), ("d", true), ("e", false)] {
            let s = match throws {
                true => w.source(&task, Throws(name, w.lines.clone())),
                false => w.source(&task, Goes(name, w.lines.clone(), true)),
            };
            std::mem::forget(s);
        }
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    nothing_is_left(&sim);
    let lines = w.lines.take();
    let (logged, gone): (Vec<_>, Vec<_>) = lines.iter().partition(|l| l.starts_with("logged"));
    assert_eq!(gone, ["e goes", "d goes", "c goes", "b goes", "a goes"]);
    assert!(!logged.is_empty());
}

/// Runs a turn of its own as it goes, in which a stream is left.
struct RunsATurn(World);

impl Drop for RunsATurn {
    fn drop(&mut self) {
        let other = World::new();
        let turn = other.sim();
        let end = turn.runtime().turn(TurnKind::Test);
        let end = end.run([], async |task: Task<'_>, []| {
            other.leaves_two(&task);
            Ok(())
        });
        assert_eq!(turn.block_on(end), TurnEnd::Value(()));
        // Not later: they need their region.
        self.0.say(other.lines.take().join(", "));
    }
}

impl Source for RunsATurn {
    fn poll_next<'r>(&mut self, _: &Task<'r>, _: &mut Context<'_>) -> Poll<Read<'r>>
    where
        Self: 'r,
    {
        Poll::Ready(Ok(None))
    }
}

/// While the streams of one region are closed those of another are, too, and
/// each of them before its own region ends.
#[test]
fn a_region_that_ends_meanwhile_closes_its_own() {
    let w = World::new();
    w.done(async |task| {
        let runs = w.source(task, RunsATurn(w.clone()));
        let goes = w.source(task, Goes("the other", w.lines.clone(), false));
        drop(over_two(&w, task, [goes, runs]));
        let mut lines = w.lines.take();
        lines.sort_unstable();
        assert_eq!(lines, ["producer goes, source goes", "the other goes"]);
        Ok(())
    });
}

/// A stream captured by one of a turn inside goes with that, not later.
#[test]
fn a_stream_from_around_goes_with_the_turn_inside() {
    let w = World::new();
    let block = w.code(|_, _| unreachable!("nobody reads it"));
    w.done(async |task| {
        let outer = w.source(task, Goes("the outer", w.lines.clone(), false));
        let before = held(task);
        let inner = task.inner_turn(TurnKind::Test);
        let end = inner.run([outer], async |task: Task<'_>, [outer]| {
            let over = w.closure(&task, w.ids.block_over, block, vec![outer]);
            let s = w.stream_of(&task, &over);
            drop(over);
            drop(s);
            assert_eq!(w.lines.take(), ["the outer goes"]);
            Ok(())
        });
        assert_eq!(end.await, TurnEnd::Value(()));
        assert_eq!(held(task), (before.0 - 1, before.1 - 1));
        Ok(())
    });
}
