//! The functions of streams (§26.11): `map`, `filter`, `take`, `merge` and
//! `collect`, and how deep they can be nested.

mod stream_support;
mod task_support;

use ryo_rt::abi::{CallArg, Completion, Failure, Fault, FaultKind, Owned, SignalKind, Status};
use ryo_rt::stream::{MAX_DEPTH, Reader, natives};
use ryo_rt::task::{Task, TurnEnd};
use stream_support::*;
use task_support::{ended, ms};

// ── `map` and `filter` ─────────────────────────────────────────────────────

#[test]
fn map_and_filter_keep_the_order() {
    let w = World::new();
    let block = w.sends("p", 1..=6);
    let (ten, odd) = (w.each(|n| n * 10), w.test(|n| n % 2 == 1));
    w.done(async |task| {
        let s = w.map(task, &w.stream(task, block), ten)?;
        assert_eq!(
            read_all(task, s).await,
            ["10", "20", "30", "40", "50", "60", "end"]
        );
        let s = w.filter(task, &w.stream(task, block), odd)?;
        assert_eq!(read_all(task, s).await, ["1", "3", "5", "end"]);
        let s = w.map(task, &w.filter(task, &w.stream(task, block), odd)?, ten)?;
        assert_eq!(read_all(task, s).await, ["10", "30", "50", "end"]);
        Ok(())
    });
}

/// Nothing runs before the result is read, and the original has one reader.
#[test]
fn map_starts_with_its_reader() {
    let w = World::new();
    let block = w.sends("p", [1, 2]);
    let ten = w.each(|n| n * 10);
    w.done(async |task| {
        let s = w.stream(task, block);
        let mapped = w.map(task, &s, ten)?;
        nap(task, 5).await?;
        assert_eq!(task.runtime().live_tasks(), 1);
        assert_eq!(held(task).1, 1);
        assert_eq!(read_all(task, s).await, ["internal"]);
        assert_eq!(read_all(task, mapped).await, ["10", "20", "end"]);
        Ok(())
    });
}

/// `f` may wait, and runs in the turn of the new stream.
#[test]
fn a_function_of_map_can_wait() {
    let w = World::new();
    let block = w.sends("p", [1, 2]);
    let slow = w.program().function(|cx, given, _| {
        let (n, nap) = (given.int(0), cx.task().unwrap().sleep(ms(10)));
        cx.wait(Box::pin(async move {
            nap.await;
            Completion::Ready(number(n + 1))
        }))
    });
    let sim = w.sim();
    let end = w.turn(&sim, async |task| {
        let s = w.map(task, &w.stream(task, block), slow)?;
        Ok(read_all(task, s).await)
    });
    assert_eq!(
        end,
        TurnEnd::Value(vec!["2".into(), "3".into(), "end".into()])
    );
    assert_eq!(sim.elapsed(), ms(20));
    assert!(sim.counts("1+0").0 > 0);
}

/// A failure of `f` is one of the stream that it makes. Nobody reads the one
/// below from then on, so its producer stops.
#[test]
fn a_function_that_fails_ends_the_stream() {
    let w = World::new();
    let block = w.sends("p", 1..);
    let fails = |at: i64| {
        w.program().function(move |cx, given, out| {
            if given.int(0) == at {
                let fault = Fault::new(FaultKind::DivisionByZero, "by zero");
                return cx.fail(Failure::Fault(fault));
            }
            out.put_int(given.int(0)).unwrap();
            Status::Done
        })
    };
    let (first, third) = (fails(1), fails(3));
    w.done(async |task| {
        for (f, expected) in [
            (first, &["division_by_zero"][..]),
            (third, &["1", "2", "division_by_zero"]),
        ] {
            let mut reader = Reader::open(w.map(task, &w.stream(task, block), f)?);
            for e in expected {
                assert_eq!(seen(&reader.read(task).await), *e);
            }
            assert_eq!(seen(&reader.read(task).await), "end");
            settle(task).await;
            let last = w.lines.take().pop().unwrap();
            assert!(last.ends_with("fails, Cancel"), "{last}");
        }
        Ok(())
    });
}

/// A `filter` takes a `bool`, and not whatever a function yields.
#[test]
fn a_function_of_filter_that_yields_no_bool_is_a_fault() {
    let w = World::new();
    let block = w.sends("p", [1, 2]);
    let same = w.each(|n| n);
    w.done(async |task| {
        let f = w.closure(task, w.ids.each, same, vec![]);
        let s = w.stream(task, block);
        let args = [CallArg::owned(&s), CallArg::owned(&f)];
        let s = made(op::<natives::Filter>(task, &args, w.ids.ints))?;
        assert_eq!(read_all(task, s).await, ["internal"]);
        Ok(())
    });
}

/// A failure of the original goes through each stream made of it.
#[test]
fn a_failure_goes_through_the_functions() {
    let w = World::new();
    let v = w.clone();
    let block = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            send(&task, &sink_of(&given), number(1)).await?;
            Err(v.bad(&task))
        })
    });
    let quiet = w.sends("q", []);
    let (same, all) = (w.each(|n| n), w.test(|_| true));
    w.done(async |task| {
        let s = || w.stream(task, block);
        let streams = [
            w.map(task, &s(), same)?,
            w.filter(task, &s(), all)?,
            w.take(task, &s(), 2)?,
            w.merge(task, &s(), &w.stream(task, quiet))?,
            w.merge(task, &w.stream(task, quiet), &s())?,
        ];
        for s in streams {
            let mut reader = Reader::open(s);
            assert_eq!(seen(&reader.read(task).await), "1");
            assert_eq!(seen(&reader.read(task).await), "Bad");
            assert_eq!(seen(&reader.read(task).await), "end");
        }
        assert_eq!(w.lines.take(), ["q: over", "q: over"]);
        // One that does not come to it leaves a line in the log.
        let s = w.take(task, &s(), 1)?;
        assert_eq!(read_all(task, s).await, ["1", "end"]);
        Ok(())
    });
    assert_eq!(w.lines.take(), ["logged error Bad"]);
}

/// The reader of a stream made of others stops: all of them do.
#[test]
fn a_reader_that_stops_stops_all_below() {
    let w = World::new();
    let block = w.sends("p", 1..);
    let (same, all) = (w.each(|n| n), w.test(|_| true));
    w.done(async |task| {
        let s = w.map(task, &w.stream(task, block), same)?;
        let s = w.filter(task, &s, all)?;
        let s = w.take(task, &w.map(task, &s, same)?, 100)?;
        let mut reader = Reader::open(s);
        assert_eq!(seen(&next(task, &mut reader).await), "1");
        assert_eq!(task.runtime().live_tasks(), 5);
        Ok(())
    });
}

// ── `take` ─────────────────────────────────────────────────────────────────

#[test]
fn take_gives_so_many_items_at_most() {
    let w = World::new();
    let block = w.sends("p", 1..=3);
    w.done(async |task| {
        for n in 0..=5 {
            let s = w.take(task, &w.stream(task, block), n)?;
            let mut expected: Vec<_> = (1..=n.min(3)).map(|n| n.to_string()).collect();
            expected.push("end".to_owned());
            assert_eq!(read_all(task, s).await, expected);
        }
        let s = w.take(task, &w.stream(task, block), i64::MAX)?;
        assert_eq!(read_all(task, s).await, ["1", "2", "3", "end"]);
        Ok(())
    });
}

/// Of none it is empty: the original is consumed, and never starts. Its block
/// is given back at once.
#[test]
fn take_of_no_items_starts_nothing() {
    let w = World::new();
    let block = w.sends("p", [1]);
    w.done(async |task| {
        let s = w.stream(task, block);
        let live = held(task);
        let none = w.take(task, &s, 0)?;
        // The new object is there, and the function value is not.
        assert_eq!(held(task), live);
        assert_eq!(read_all(task, none).await, ["end"]);
        assert_eq!(read_all(task, s).await, ["internal"]);
        Ok(())
    });
    assert!(w.lines.take().is_empty());
}

/// Fewer than none is a fault, and the stream can still be read (*interim*).
#[test]
fn take_of_less_than_nothing_is_a_fault() {
    let w = World::new();
    let block = w.sends("p", [1]);
    w.done(async |task| {
        let s = w.stream(task, block);
        for n in [-1, i64::MIN] {
            let failure = w.take(task, &s, n).unwrap_err();
            assert_eq!(kind_of(&failure), FaultKind::Index);
        }
        assert_eq!(read_all(task, s).await, ["1", "end"]);
        Ok(())
    });
}

/// With the last item the original is closed, before anybody has that item.
/// What it fails with afterwards is logged.
#[test]
fn take_closes_the_original_with_its_last_item() {
    let w = World::new();
    let v = w.clone();
    let block = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            let out = sink_of(&given);
            send(&task, &out, number(1)).await?;
            let sent = send(&task, &out, number(2)).await;
            v.say(format!(
                "2: {}",
                sent.map_or_else(|f| shown(&f), |()| "sent".into())
            ));
            Err(v.bad(&task))
        })
    });
    w.done(async |task| {
        let mut reader = Reader::open(w.take(task, &w.stream(task, block), 1)?);
        assert_eq!(seen(&reader.read(task).await), "1");
        // The reader is still there, and has nothing open.
        settle(task).await;
        assert_eq!(w.lines.take(), ["2: Cancel", "logged error Bad"]);
        assert_eq!(seen(&reader.read(task).await), "end");
        Ok(())
    });
    assert!(w.lines.take().is_empty());
}

// ── `merge` ────────────────────────────────────────────────────────────────

/// A block that sends each item after a time of its own.
fn sends_after(w: &World, items: &'static [(u64, i64)]) -> u32 {
    w.code(move |task, given| {
        Box::pin(async move {
            for &(time, n) in items {
                if time > 0 {
                    nap(&task, time).await?;
                }
                send(&task, &sink_of(&given), number(n)).await?;
            }
            Ok(())
        })
    })
}

/// The items come as they arrive, and the end when both have ended.
#[test]
fn merge_gives_the_items_as_they_arrive() {
    let w = World::new();
    let a = sends_after(&w, &[(10, 1), (20, 2), (5, 3)]);
    let b = sends_after(&w, &[(15, 11), (5, 12)]);
    let none = sends_after(&w, &[]);
    w.done(async |task| {
        let s = w.merge(task, &w.stream(task, a), &w.stream(task, b))?;
        assert_eq!(read_all(task, s).await, ["1", "11", "12", "2", "3", "end"]);
        let s = w.merge(task, &w.stream(task, none), &w.stream(task, b))?;
        assert_eq!(read_all(task, s).await, ["11", "12", "end"]);
        let s = w.merge(task, &w.stream(task, b), &w.stream(task, none))?;
        assert_eq!(read_all(task, s).await, ["11", "12", "end"]);
        let s = w.merge(task, &w.stream(task, none), &w.stream(task, none))?;
        assert_eq!(read_all(task, s).await, ["end"]);
        Ok(())
    });
}

/// If both always have something they take turns, the first at first
/// (*interim*).
#[test]
fn merge_lets_neither_starve() {
    let w = World::new();
    let (a, b) = (w.sends("a", 1..=4), w.sends("b", 11..=14));
    w.done(async |task| {
        let s = w.merge(task, &w.stream(task, a), &w.stream(task, b))?;
        let all = read_all(task, s).await;
        assert_eq!(all, ["1", "11", "2", "12", "3", "13", "4", "14", "end"]);
        // With a reader that takes its time as well.
        let s = w.merge(task, &w.stream(task, a), &w.stream(task, b))?;
        let mut reader = Reader::open(s);
        for n in [1, 11, 2, 12, 3, 13, 4, 14] {
            assert_eq!(seen(&reader.read(task).await), n.to_string());
            nap(task, 5).await?;
        }
        assert_eq!(seen(&reader.read(task).await), "end");
        // And among sources, which always have one.
        let source = |from| w.source(task, Counts(from));
        let mut reader = Reader::open(w.merge(task, &source(100), &source(200))?);
        for n in [100, 200, 101, 201, 102, 202] {
            assert_eq!(seen(&reader.read(task).await), n.to_string());
        }
        Ok(())
    });
}

/// The first read starts both, the first one first, also if that has an item
/// at once.
#[test]
fn merge_starts_both_with_its_first_read() {
    let w = World::new();
    let says = |name: &'static str| {
        let v = w.clone();
        w.code(move |task, given| {
            let v = v.clone();
            Box::pin(async move {
                v.say(name);
                send(&task, &sink_of(&given), number(1)).await
            })
        })
    };
    let (a, b) = (says("a"), says("b"));
    w.done(async |task| {
        let s = w.merge(task, &w.stream(task, a), &w.stream(task, b))?;
        let mut reader = Reader::open(s);
        nap(task, 5).await?;
        assert!(w.lines.all().is_empty());
        assert!(reader.read(task).await?.is_some());
        assert_eq!(w.lines.take(), ["a", "b"]);
        let of_source = w.source(task, Counts(0));
        let mut reader = Reader::open(w.merge(task, &of_source, &w.stream(task, b))?);
        assert_eq!(seen(&reader.read(task).await), "0");
        nap(task, 5).await?;
        assert_eq!(w.lines.take(), ["b"]);
        // The same of one that it starts and has not asked yet.
        let both = w.merge(task, &w.stream(task, a), &w.stream(task, b))?;
        let mut reader = Reader::open(w.merge(task, &w.source(task, Counts(0)), &both)?);
        assert_eq!(seen(&reader.read(task).await), "0");
        nap(task, 5).await?;
        assert_eq!(w.lines.take(), ["a", "b"]);
        Ok(())
    });
}

/// A failure of one ends the whole, and the other is closed. What that has
/// waiting is given back.
#[test]
fn merge_ends_with_the_first_failure() {
    let w = World::new();
    let v = w.clone();
    let fails = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            send(&task, &sink_of(&given), number(1)).await?;
            Err(v.bad(&task))
        })
    });
    let endless = w.sends("b", 11..);
    w.done(async |task| {
        let s = w.merge(task, &w.stream(task, fails), &w.stream(task, endless))?;
        let mut reader = Reader::open(s);
        assert_eq!(seen(&reader.read(task).await), "1");
        assert_eq!(seen(&reader.read(task).await), "11");
        assert_eq!(seen(&reader.read(task).await), "Bad");
        assert_eq!(seen(&reader.read(task).await), "end");
        settle(task).await;
        let last = w.lines.take().pop().unwrap();
        assert!(last.ends_with("fails, Cancel"), "{last}");
        Ok(())
    });
    assert!(w.lines.take().is_empty());
}

// ── `collect` ──────────────────────────────────────────────────────────────

#[test]
fn collect_gives_every_item() {
    let w = World::new();
    let (none, some) = (w.sends("p", []), sends_after(&w, &[(0, 1), (5, 2), (0, 3)]));
    let v = w.clone();
    let fails = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            send(&task, &sink_of(&given), number(1)).await?;
            Err(v.bad(&task))
        })
    });
    w.done(async |task| {
        assert_eq!(w.collect(task, &w.stream(task, none)).await?, []);
        assert_eq!(w.collect(task, &w.stream(task, some)).await?, [1, 2, 3]);
        let failure = w.collect(task, &w.stream(task, fails)).await.unwrap_err();
        assert_eq!(shown(&failure), "Bad");
        let s = w.take(task, &w.source(task, Counts(0)), 2_500)?;
        let all = w.collect(task, &s).await?;
        assert_eq!(all, (0..2_500).collect::<Vec<_>>());
        Ok(())
    });
}

/// One that is cancelled closes the stream.
#[test]
fn a_collect_that_is_cancelled_closes_the_stream() {
    let w = World::new();
    let block = w.code(|task, given| {
        Box::pin(async move {
            for n in 1.. {
                send(&task, &sink_of(&given), number(n)).await?;
                nap(&task, 10).await?;
            }
            Ok(())
        })
    });
    let sim = w.sim();
    let at = ms(35);
    let end = w.turn(&sim, async |task| {
        sim.raise_at(&task.signals(), at, SignalKind::Cancel);
        w.collect(task, &w.stream(task, block)).await
    });
    assert_eq!(end, ended(SignalKind::Cancel));
    assert!(sim.elapsed() < ms(40));
    // The whole is one wait of the task.
    assert_eq!(sim.counts("1").0, 1);
}

// ── How deep ───────────────────────────────────────────────────────────────

/// A stream over `deep` others, one in the other.
fn chain<'r>(w: &World, task: &Task<'r>, merges: bool, deep: u32) -> Owned<'r> {
    let mut s = w.source(task, Counts(1));
    for _ in 0..deep {
        s = if merges {
            w.merge(task, &s, &w.source(task, Ends)).unwrap()
        } else {
            w.take(task, &s, 10).unwrap()
        };
    }
    s
}

/// Streams made of streams, as deep as they may be, fit on a stack of 2 MiB:
/// to be read, and to be dropped before and after that. One more is a fault
/// that consumes nothing (*interim*).
#[test]
fn the_deepest_chain_fits_on_a_small_stack() {
    // Miri takes minutes for so many levels.
    let deep = if cfg!(miri) { 20 } else { MAX_DEPTH };
    let on_small_stack = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || {
            let w = World::new();
            let same = w.each(|n| n);
            w.done(async |task| {
                for merges in [false, true] {
                    drop(chain(&w, task, merges, deep));
                    let s = chain(&w, task, merges, deep);
                    if deep == MAX_DEPTH {
                        let too_deep = [
                            w.take(task, &s, 1).unwrap_err(),
                            w.map(task, &s, same).unwrap_err(),
                            w.merge(task, &s, &w.source(task, Counts(1))).unwrap_err(),
                            w.merge(task, &w.source(task, Counts(1)), &s).unwrap_err(),
                        ];
                        for failure in too_deep {
                            assert_eq!(kind_of(&failure), FaultKind::StackOverflow);
                        }
                    }
                    let mut reader = Reader::open(s);
                    assert_eq!(seen(&reader.read(task).await), "1");
                    assert_eq!(seen(&reader.read(task).await), "2");
                }
                Ok(())
            });
        });
    on_small_stack.unwrap().join().unwrap();
}

/// The same of `map`, where each stream has a turn.
#[test]
fn a_deep_chain_of_turns_can_be_read_and_stopped() {
    let deep = if cfg!(miri) { 10 } else { MAX_DEPTH };
    let on_small_stack = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || {
            let w = World::new();
            let add = w.each(|n| n + 1);
            w.done(async |task| {
                let mut s = w.source(task, Counts(0));
                for _ in 0..deep {
                    s = w.map(task, &s, add)?;
                }
                let mut reader = Reader::open(s);
                assert_eq!(seen(&reader.read(task).await), deep.to_string());
                assert_eq!(seen(&reader.read(task).await), (deep + 1).to_string());
                assert_eq!(task.runtime().live_tasks(), deep as usize + 1);
                Ok(())
            });
        });
    on_small_stack.unwrap().join().unwrap();
}

/// Unread it is one state in the other, and goes as such.
#[test]
#[cfg_attr(miri, ignore = "so many levels take minutes")]
fn the_deepest_chain_of_turns_can_be_dropped_unread() {
    let on_small_stack = std::thread::Builder::new().stack_size(2 << 20).spawn(|| {
        let w = World::new();
        let same = w.each(|n| n);
        w.done(async |task| {
            let mut s = w.source(task, Counts(0));
            for _ in 0..MAX_DEPTH {
                s = w.map(task, &s, same)?;
            }
            assert_eq!(
                kind_of(&w.map(task, &s, same).unwrap_err()),
                FaultKind::StackOverflow
            );
            Ok(())
        });
    });
    on_small_stack.unwrap().join().unwrap();
}
