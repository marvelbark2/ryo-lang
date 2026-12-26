//! Streams as a program sees them (§16.1, §16.2): when a producer runs, how far
//! it gets, how a stream ends, and what closing one does.

mod stream_support;
mod task_support;

use ryo_rt::abi::{CallArg, Failure, FaultKind, SignalKind, Status, Value};
use ryo_rt::stream::{Reader, natives};
use ryo_rt::task::testing::Point;
use ryo_rt::task::{ReadContext, Task, TurnEnd, TurnKind};
use stream_support::*;
use task_support::{ended, failed, int, ms, nothing_is_left};

fn is_internal(failure: &Failure<'_>) -> bool {
    kind_of(failure) == FaultKind::Internal
}

// ── §16.1 ──────────────────────────────────────────────────────────────────

/// §16.1(4): what a producer has started is stopped with it. That goes for one
/// that its reader leaves, and for one that a signal of another's ends.
#[test]
fn what_a_producer_has_started_stops_with_it() {
    let w = World::new();
    let stopped = w.code(|task, given| {
        Box::pin(async move {
            send(&task, &sink_of(&given), number(1)).await?;
            task.signals().raise(SignalKind::Cancel);
            send(&task, &sink_of(&given), number(2)).await
        })
    });
    let endless = w.sends("endless", 1..);
    let v = w.clone();
    let passes_on = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            let _runs_on = task.continuation().start(|other| async move {
                let slept = nap(&other, 1_000).await;
                v.say(format!("the other: {}", seen(&slept.map(|()| None))));
                Ok(())
            });
            let mut reader = Reader::open(given.captured(0));
            while let Some(item) = reader.read(&task).await? {
                send(&task, &sink_of(&given), item).await?;
            }
            Ok(())
        })
    });
    for (block, reads) in [(endless, &["1"][..]), (stopped, &["1", "Cancel"])] {
        let sim = w.sim();
        let end = w.turn(&sim, async |task| {
            let s = w.stream(task, block);
            let over = w.closure(task, w.ids.block_over, passes_on, vec![s]);
            let mut reader = Reader::open(w.stream_of(task, &over));
            for expected in reads {
                assert_eq!(seen(&reader.read(task).await), *expected);
            }
            Ok(())
        });
        assert_eq!(end, TurnEnd::Value(()));
        let lines = w.lines.take();
        assert!(lines.contains(&"the other: Cancel".to_owned()), "{lines:?}");
        assert!(sim.elapsed() < ms(20));
    }
}

/// §16.1(1), §16.2(1), §16.2(4).
#[test]
fn a_reader_gets_every_item_in_order_and_then_the_end() {
    let w = World::new();
    let block = w.sends("p", [1, 2, 3]);
    let all = w.done(async |task| {
        let mut reader = Reader::open(w.stream(task, block));
        let mut all = Vec::new();
        for _ in 0..6 {
            all.push(seen(&next(task, &mut reader).await));
        }
        Ok(all)
    });
    assert_eq!(all, ["1", "2", "3", "end", "end", "end"]);
}

/// §16.1(1): whoever comes second finds nothing, and the first keeps what it
/// has.
#[test]
fn a_second_reader_gets_a_fault() {
    let w = World::new();
    let block = w.sends("p", [1, 2]);
    w.done(async |task| {
        let s = w.stream(task, block);
        let mut first = Reader::open(s.clone());
        let mut second = Reader::open(s.clone());
        assert_eq!(seen(&first.read(task).await), "1");
        assert_eq!(seen(&second.read(task).await), "internal");
        assert_eq!(seen(&second.read(task).await), "end");
        let mut third = Reader::open(s);
        assert_eq!(seen(&next(task, &mut third).await), "internal");
        assert_eq!(seen(&next(task, &mut third).await), "end");
        assert_eq!(seen(&first.read(task).await), "2");
        assert_eq!(seen(&first.read(task).await), "end");
        Ok(())
    });
}

/// §16.1(1): the functions refuse such a stream when they are called.
#[test]
fn what_was_read_can_be_passed_to_no_function() {
    let w = World::new();
    let block = w.sends("p", [1, 2]);
    let (each, test) = (w.each(|n| n), w.test(|_| true));
    w.done(async |task| {
        let read = || {
            let s = w.stream(task, block);
            drop(Reader::open(s.clone()));
            s
        };
        assert!(is_internal(&w.map(task, &read(), each).unwrap_err()));
        assert!(is_internal(&w.filter(task, &read(), test).unwrap_err()));
        assert!(is_internal(&w.take(task, &read(), 1).unwrap_err()));
        assert!(is_internal(&w.collect(task, &read()).await.unwrap_err()));
        // What was passed on is as good as read.
        let s = w.stream(task, block);
        let taken = w.take(task, &s, 5)?;
        assert!(is_internal(&w.take(task, &s, 5).unwrap_err()));
        assert_eq!(read_all(task, taken).await, ["1", "2", "end"]);
        Ok(())
    });
    assert_eq!(w.lines.take(), ["p: 1 is sent", "p: 2 is sent", "p: over"]);
}

#[test]
fn a_call_that_fails_has_consumed_nothing() {
    let w = World::new();
    let block = w.sends("p", [1]);
    w.done(async |task| {
        let s = w.stream(task, block);
        assert!(is_internal(&w.merge(task, &s, &s).unwrap_err()));
        let read = w.stream(task, block);
        drop(Reader::open(read.clone()));
        assert!(is_internal(&w.merge(task, &s, &read).unwrap_err()));
        assert!(is_internal(&w.merge(task, &read, &s).unwrap_err()));
        let below = w.take(task, &s, -1).unwrap_err();
        assert_eq!(kind_of(&below), FaultKind::Index);
        assert_eq!(read_all(task, s).await, ["1", "end"]);
        Ok(())
    });
}

/// §16.1(2): the loop waits for an item, whichever way it reads.
#[test]
fn a_read_waits_until_there_is_an_item() {
    let w = World::new();
    let block = w.code(|task, given| {
        Box::pin(async move {
            nap(&task, 5).await?;
            send(&task, &sink_of(&given), number(1)).await?;
            nap(&task, 5).await
        })
    });
    let sim = w.sim();
    let end = w.turn(&sim, async |task| {
        for by_next in [true, false] {
            let begun = sim.elapsed();
            let mut reader = Reader::open(w.stream(task, block));
            let mut read = async || {
                if by_next {
                    seen(&next(task, &mut reader).await)
                } else {
                    seen(&reader.read(task).await)
                }
            };
            assert_eq!(read().await, "1");
            assert_eq!(sim.elapsed() - begun, ms(5));
            assert_eq!(read().await, "end");
            assert_eq!(sim.elapsed() - begun, ms(10));
        }
        Ok(())
    });
    assert_eq!(end, TurnEnd::Value(()));
}

/// §16.1(2), §16.2(4): what the producer fails with is thrown by the read, once,
/// and is logged nowhere.
#[test]
fn a_failure_is_thrown_after_the_items_before_it() {
    let w = World::new();
    for items in 0..3_i64 {
        for bad in [true, false] {
            let v = w.clone();
            let block = w.code(move |task, given| {
                let v = v.clone();
                Box::pin(async move {
                    for n in 0..items {
                        send(&task, &sink_of(&given), number(n)).await?;
                    }
                    if bad {
                        return Err(v.bad(&task));
                    }
                    let fault = ryo_rt::abi::Fault::new(FaultKind::DivisionByZero, "by zero");
                    Err(Failure::Fault(fault))
                })
            });
            w.done(async |task| {
                let mut expected: Vec<String> = (0..items).map(|n| n.to_string()).collect();
                expected.push(if bad { "Bad" } else { "division_by_zero" }.to_owned());
                let mut reader = Reader::open(w.stream(task, block));
                for e in expected {
                    assert_eq!(seen(&next(task, &mut reader).await), e);
                }
                assert_eq!(seen(&next(task, &mut reader).await), "end");
                assert_eq!(seen(&reader.read(task).await), "end");
                Ok(())
            });
        }
    }
    assert!(w.lines.take().is_empty());
}

/// §16.1(4): a reader that stops after some of the items.
#[test]
fn a_reader_that_stops_cancels_the_producer() {
    let w = World::new();
    let block = w.sends("p", 1..);
    w.done(async |task| {
        let mut reader = Reader::open(w.stream(task, block));
        assert_eq!(seen(&next(task, &mut reader).await), "1");
        assert_eq!(seen(&next(task, &mut reader).await), "2");
        nap(task, 5).await?;
        let begun = task.signals().source().moment();
        drop(reader);
        // It does not wait for the producer.
        assert_eq!(task.signals().source().moment(), begun);
        w.say("the reader goes on");
        Ok(())
    });
    assert_eq!(
        w.lines.take(),
        [
            "p: 1 is sent",
            "p: 2 is sent",
            "the reader goes on",
            "p: 3 fails, Cancel"
        ]
    );
}

/// The producer has not run since its item was taken. That it is stopped comes
/// first then, as with any wait: its `send` fails, and the item was read all the
/// same.
#[test]
fn a_reader_that_stops_at_once_comes_before_the_item_it_took() {
    let w = World::new();
    let block = w.sends("p", 1..);
    w.done(async |task| {
        let mut reader = Reader::open(w.stream(task, block));
        assert_eq!(seen(&reader.read(task).await), "1");
        assert_eq!(seen(&reader.read(task).await), "2");
        Ok(())
    });
    assert_eq!(w.lines.take(), ["p: 1 is sent", "p: 2 fails, Cancel"]);
}

/// §16.1(4): a reader that fails takes its frame with it, and so the stream.
#[test]
fn a_reader_that_fails_cancels_the_producer() {
    let w = World::new();
    let block = w.sends("p", 1..);
    let end: TurnEnd<()> = w.run(async |task| {
        let mut reader = Reader::open(w.stream(task, block));
        assert_eq!(seen(&reader.read(task).await), "1");
        Err(w.bad(task))
    });
    assert_eq!(end, failed("Bad"));
    assert_eq!(w.lines.take(), ["p: 1 is sent", "p: 2 fails, Cancel"]);
}

/// §16.1(4): a reader that is cancelled, while it waits and between two reads.
#[test]
fn a_cancelled_reader_cancels_the_producer() {
    let w = World::new();
    let v = w.clone();
    let slow = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            let out = sink_of(&given);
            for n in 1.. {
                send(&task, &out, number(n)).await?;
                if let Err(failure) = nap(&task, 10).await {
                    v.say(format!("asleep: {}", shown(&failure)));
                    return Err(failure);
                }
            }
            Ok(())
        })
    });
    for point in [Point::InWait(2), Point::BeforeWait(2)] {
        let sim = w.sim();
        sim.raise("1", point, SignalKind::Cancel);
        let end: TurnEnd<()> = w.turn(&sim, async |task| {
            let mut reader = Reader::open(w.stream(task, slow));
            assert_eq!(seen(&next(task, &mut reader).await), "1");
            let failure = next(task, &mut reader).await.unwrap_err();
            Err(failure)
        });
        assert_eq!(end, ended(SignalKind::Cancel));
        assert!(sim.reached_all_points());
        assert_eq!(w.lines.take(), ["asleep: Cancel"]);
    }
}

/// §16.1(4): the turn misses its limit, and all of it is dropped where it is.
#[test]
fn a_reader_that_is_dropped_with_its_turn_leaves_nothing() {
    let w = World::new();
    let v = w.clone();
    let block = w.code(move |task, given| {
        let told = Told(v.lines.clone(), "the block");
        Box::pin(async move {
            let _told = told;
            send(&task, &sink_of(&given), number(1)).await?;
            // Hears no signal.
            task.sleep(ms(1_000_000)).await;
            Ok(())
        })
    });
    let sim = w.builder().runtime(|r| r.grace(ms(20))).build();
    let turn =
        sim.runtime()
            .turn(TurnKind::Test)
            .timeout(ms(10))
            .run([], async |task: Task<'_>, []| {
                let mut reader = Reader::open(w.stream(&task, block));
                assert_eq!(seen(&reader.read(&task).await), "1");
                assert_eq!(seen(&reader.read(&task).await), "Deadline");
                task.sleep(ms(1_000_000)).await;
                Ok(())
            });
    assert_eq!(sim.block_on(turn), TurnEnd::Abandoned);
    assert_eq!(sim.elapsed(), ms(30));
    nothing_is_left(&sim);
    assert_eq!(w.lines.take(), ["the block is dropped"]);
}

// ── §16.2(2): the start ────────────────────────────────────────────────────

/// It starts when it is first read: not when it is made, and not when it is
/// opened. One that nobody reads never runs.
#[test]
fn a_producer_starts_with_the_first_read() {
    let w = World::new();
    let block = w.sends("p", [1]);
    let sim = w.sim();
    let end = w.turn(&sim, async |task| {
        let never = w.stream(task, block);
        let opened = Reader::open(w.stream(task, block));
        let mut reader = Reader::open(w.stream(task, block));
        nap(task, 5).await?;
        assert_eq!(sim.runtime().live_tasks(), 1);
        assert!(w.lines.all().is_empty());
        drop((never, opened));
        assert_eq!(seen(&reader.read(task).await), "1");
        assert!(sim.runtime().live_tasks() == 2 || w.lines.all().len() == 2);
        Ok(())
    });
    assert_eq!(end, TurnEnd::Value(()));
    assert_eq!(w.lines.take(), ["p: 1 is sent", "p: over"]);
    // The first continuation turn of the reader is the one of the third stream.
    assert!(sim.counts("1+0").0 > 0);
    assert_eq!(sim.counts("1+1").0, 0);
}

/// A stream that is left in the region goes with that, and with it what its
/// block has captured.
#[test]
fn a_stream_that_is_never_read_keeps_nothing() {
    let w = World::new();
    let block = w.sends("p", [1]);
    let over = w.code(|_, _| unreachable!("nobody reads it"));
    w.done(async |task| {
        let inner = w.stream(task, block);
        let around = w.closure(task, w.ids.block_over, over, vec![inner]);
        let s = w.stream_of(task, &around);
        drop(around);
        assert_eq!(held(task).1, 2);
        // A count of the object keeps nothing once somebody has the stream.
        let reader = Reader::open(s.clone());
        assert_eq!(held(task).1, 1);
        drop(reader);
        assert_eq!(held(task).1, 0);
        assert!(is_stream(s.val()));
        Ok(())
    });
    let sim = w.sim();
    let turn = sim
        .runtime()
        .turn(TurnKind::Test)
        .run([], async |task: Task<'_>, []| {
            // The end of the turn finds it.
            std::mem::forget(w.stream(&task, block));
            Ok(())
        });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    nothing_is_left(&sim);
    assert!(w.lines.take().is_empty());
}

/// Reads the stream that the function captures, and says what it has read.
fn reads(w: &World) -> u32 {
    let v = w.clone();
    w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            let all = read_all(&task, given.captured(0)).await;
            v.say(format!("read {}", all.join(" ")));
            Ok(())
        })
    })
}

/// The task that reads first is the one that the producer's turn goes on from:
/// here a branch, which has the stream from its parent.
#[test]
fn a_stream_can_be_read_in_a_branch() {
    let w = World::new();
    let block = w.sends("p", [1, 2]);
    let (reads, nothing) = (reads(&w), w.code(|_, _| Box::pin(async { Ok(()) })));
    let sim = w.sim();
    let end = w.turn(&sim, async |task| {
        let s = w.stream(task, block);
        let a = w.closure(task, w.ids.unit_over, reads, vec![s]);
        let b = w.closure(task, w.ids.unit, nothing, vec![]);
        beside(task, &a, &b).await
    });
    assert_eq!(end, TurnEnd::Value(()));
    let lines = w.lines.take();
    assert_eq!(
        lines,
        ["p: 1 is sent", "p: 2 is sent", "p: over", "read 1 2 end"]
    );
    assert!(sim.counts("1.0+0").0 > 0);
}

/// The block of one stream captures another and reads that.
#[test]
fn a_stream_can_be_read_from_a_capture() {
    let w = World::new();
    let block = w.sends("p", [1, 2]);
    let over = w.code(|task, given| {
        Box::pin(async move {
            let mut reader = Reader::open(given.captured(0));
            while let Some(item) = next(&task, &mut reader).await? {
                for _ in 0..2 {
                    send(&task, &sink_of(&given), number(int(&item))).await?;
                }
            }
            Ok(())
        })
    });
    let sim = w.sim();
    let end = w.turn(&sim, async |task| {
        let s = w.stream(task, block);
        let twice = w.closure(task, w.ids.block_over, over, vec![s]);
        let all = read_all(task, w.stream_of(task, &twice)).await;
        assert_eq!(all, ["1", "1", "2", "2", "end"]);
        // The other way round: the reader stops, and so do both.
        let s = w.stream(task, block);
        let twice = w.closure(task, w.ids.block_over, over, vec![s]);
        let mut reader = Reader::open(w.stream_of(task, &twice));
        drop(twice);
        assert_eq!(seen(&reader.read(task).await), "1");
        Ok(())
    });
    assert_eq!(end, TurnEnd::Value(()));
    // It was started by the producer that reads it.
    assert!(sim.counts("1+0+0").0 > 0);
    let lines = w.lines.take();
    let first = ["p: 1 is sent", "p: 2 is sent", "p: over"];
    assert_eq!(
        lines,
        [&first[..], &["p: 1 is sent", "p: 2 fails, Cancel"]].concat()
    );
}

/// A stream of the outer turn is read in one inside it. The items then live in
/// the region of that, and the producer goes on from it.
#[test]
fn a_stream_can_be_read_in_a_turn_inside() {
    let w = World::new();
    let block = w.code(|task, given| {
        Box::pin(async move {
            for s in ["one", "two", "three"] {
                send(&task, &sink_of(&given), text(&task, s)).await?;
            }
            Ok(())
        })
    });
    let sim = w.sim();
    let end = w.turn(&sim, async |task| {
        for stops in [false, true] {
            let ty = w.ids.texts;
            let block = w.closure(task, w.ids.block, block, vec![]);
            let s = made(op::<natives::Make>(task, &[CallArg::owned(&block)], ty))?;
            drop(block);
            let inside = task.inner_turn(TurnKind::Test);
            let inside = inside.run([s], async |inner: Task<'_>, [s]| {
                let mut reader = Reader::open(s);
                assert_eq!(seen(&next(&inner, &mut reader).await), "one");
                assert_eq!(seen(&reader.read(&inner).await), "two");
                if !stops {
                    assert_eq!(seen(&reader.read(&inner).await), "three");
                    assert_eq!(seen(&reader.read(&inner).await), "end");
                }
                Ok(())
            });
            assert_eq!(inside.await, TurnEnd::Value(()));
        }
        Ok(())
    });
    assert_eq!(end, TurnEnd::Value(()));
    assert!(sim.counts("1/0+0").0 > 0);
    assert!(w.lines.take().is_empty());
}

/// It is a turn of its own: what limits the reader does not limit it, and it is
/// a task beside its reader's.
#[test]
fn a_producer_has_a_turn_of_its_own() {
    let w = World::new();
    let v = w.clone();
    let block = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            assert_eq!(task.kind(), TurnKind::Continuation);
            assert!(task.signals().deadline().is_none());
            send(&task, &sink_of(&given), number(1)).await?;
            v.say("the producer goes on");
            Ok(())
        })
    });
    let sim = w.sim();
    let turn =
        sim.runtime()
            .turn(TurnKind::Test)
            .timeout(ms(100))
            .run([], async |task: Task<'_>, []| {
                assert!(task.signals().deadline().is_some());
                let mut reader = Reader::open(w.stream(&task, block));
                assert_eq!(seen(&reader.read(&task).await), "1");
                assert_eq!(seen(&reader.read(&task).await), "end");
                Ok(())
            });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    nothing_is_left(&sim);
    assert_eq!(w.lines.take(), ["the producer goes on"]);
}

/// It has the contexts that its reader has at the first read: not those of the
/// time when the stream was made or opened, nor what comes later (§11.3(2)).
#[test]
fn a_producer_has_the_contexts_of_its_reader() {
    let w = World::new();
    let v = w.clone();
    let block = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            for n in 1..=2 {
                let ReadContext::Here(Ok(value)) = task.read_context(0) else {
                    panic!("its reader has it");
                };
                v.say(seen(&Ok(Some(value))));
                send(&task, &sink_of(&given), number(n)).await?;
            }
            Ok(())
        })
    });
    w.done(async |task| {
        let first = task.with_contexts(vec![(0, number(10))]);
        let mut reader = Reader::open(w.stream(task, block));
        drop(first);
        let second = task.with_contexts(vec![(0, number(20))]);
        assert_eq!(seen(&reader.read(task).await), "1");
        drop(second);
        let _third = task.with_contexts(vec![(0, number(30))]);
        assert_eq!(seen(&reader.read(task).await), "2");
        assert_eq!(w.lines.take(), ["20", "20"]);
        Ok(())
    });
}

/// Under a signal that is due nothing starts.
#[test]
fn a_reader_that_is_being_stopped_starts_nothing() {
    let w = World::new();
    let block = w.sends("p", [1]);
    for by_next in [true, false] {
        let end: TurnEnd<()> = w.run(async |task| {
            let mut reader = Reader::open(w.stream(task, block));
            task.signals().raise(SignalKind::Cancel);
            let read = if by_next {
                next(task, &mut reader).await
            } else {
                reader.read(task).await
            };
            assert_eq!(task.runtime().live_tasks(), 1);
            Err(read.unwrap_err())
        });
        assert_eq!(end, ended(SignalKind::Cancel));
    }
    assert!(w.lines.take().is_empty());
}

/// Deferred code of a task that is being stopped reads a stream. What it starts
/// is stopped as well, so one that has not started gives nothing, and one that
/// has goes on until its reader goes.
#[test]
fn deferred_code_can_read_only_what_has_started() {
    let w = World::new();
    let block = w.sends("p", 1..);
    w.done(async |task| {
        let mut started = Reader::open(w.stream(task, block));
        let mut unread = Reader::open(w.stream(task, block));
        assert_eq!(seen(&started.read(task).await), "1");
        task.signals().raise(SignalKind::Cancel);
        assert_eq!(seen(&started.read(task).await), "Cancel");
        w.lines.take();
        assert_eq!(seen(&started.read(task).await), "2");
        assert_eq!(seen(&started.read(task).await), "3");
        assert_eq!(seen(&next(task, &mut unread).await), "Cancel");
        Ok(())
    });
    let lines = w.lines.take();
    assert_eq!(
        lines,
        ["p: 2 is sent", "p: 3 is sent", "p: 4 fails, Cancel"]
    );
}

/// The reader goes after it has asked, and before the producer has run: its
/// block is not called (*interim*).
#[test]
fn a_producer_that_is_cancelled_before_its_first_step_never_runs() {
    let w = World::new();
    // It says so at once, and not after a wait that a signal would end.
    let lines = w.lines.clone();
    let block = w.program().function(move |_, _, _| {
        lines.say("the block is called");
        Status::Done
    });
    w.done(async |task| {
        let lines = w.lines.clone();
        let in_rust = rust_stream(&w, task, move |_, _| {
            lines.say("the producer is called");
            Box::pin(async { Ok(()) })
        });
        for s in [w.stream(task, block), in_rust] {
            let mut reader = Reader::open(s);
            poll_once(task, &mut reader).await;
            assert_eq!(task.runtime().live_tasks(), 2);
            drop(reader);
            settle(task).await;
            assert!(w.lines.take().is_empty());
        }
        // Without the drop it is.
        let mut reader = Reader::open(w.stream(task, block));
        assert_eq!(seen(&reader.read(task).await), "end");
        assert_eq!(w.lines.take(), ["the block is called"]);
        Ok(())
    });
}

// ── §16.2(3): the pace ─────────────────────────────────────────────────────

/// In time: the producer runs up to its second `send` before the reader has the
/// first item, and does not go on from it before the reader asks again.
#[test]
fn a_producer_is_one_item_ahead_of_its_reader_at_most() {
    let w = World::new();
    let block = w.sends("p", 1..=4);
    w.done(async |task| {
        let mut reader = Reader::open(w.stream(task, block));
        for n in 1..=4 {
            w.say("a read");
            assert_eq!(seen(&reader.read(task).await), n.to_string());
            w.say(format!("the reader has {n}"));
            nap(task, 100).await?;
        }
        assert_eq!(seen(&reader.read(task).await), "end");
        Ok(())
    });
    assert_eq!(
        w.lines.take(),
        [
            "a read",
            "p: 1 is sent",
            "the reader has 1",
            "a read",
            "the reader has 2",
            // Only now does the wait of the second `send` end.
            "p: 2 is sent",
            "a read",
            "the reader has 3",
            "p: 3 is sent",
            "a read",
            "the reader has 4",
            "p: 4 is sent",
            "p: over",
        ]
    );
}

/// A slow reader slows its producer down, by as much.
#[test]
fn a_producer_waits_for_a_slow_reader() {
    let w = World::new();
    let v = w.clone();
    let block = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            let source = task.signals().source().clone();
            let begun = source.moment();
            for n in 1..=3 {
                send(&task, &sink_of(&given), number(n)).await?;
                v.say(format!("{:?}", source.moment().since(begun)));
            }
            Ok(())
        })
    });
    w.done(async |task| {
        let mut reader = Reader::open(w.stream(task, block));
        for _ in 0..3 {
            reader.read(task).await?;
            nap(task, 10).await?;
        }
        Ok(())
    });
    assert_eq!(w.lines.take(), ["0ns", "10ms", "20ms"]);
}

#[test]
fn an_item_can_be_null() {
    let w = World::new();
    let block = w.code(|task, given| {
        Box::pin(async move {
            let out = sink_of(&given);
            send(&task, &out, Value::Null).await?;
            send(&task, &out, number(1)).await?;
            send(&task, &out, Value::Null).await
        })
    });
    w.done(async |task| {
        let block = w.closure(task, w.ids.block, block, vec![]);
        let make = || op::<natives::Make>(task, &[CallArg::owned(&block)], w.ids.maybes);
        let all = read_all(task, made(make())?).await;
        assert_eq!(all, ["null", "1", "null", "end"]);
        let mut reader = Reader::open(made(make())?);
        assert_eq!(seen(&reader.read(task).await), "null");
        assert_eq!(seen(&reader.read(task).await), "1");
        Ok(())
    });
}

// ── §16.2(4): the ending ───────────────────────────────────────────────────

/// The end comes after the items of deferred code as well.
#[test]
fn the_ending_comes_after_what_deferred_code_sends() {
    let w = World::new();
    let v = w.clone();
    let block = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            let out = sink_of(&given);
            send(&task, &out, number(1)).await?;
            let failure = v.bad(&task);
            // What was deferred runs, and then the block fails.
            send(&task, &out, number(2)).await?;
            nap(&task, 5).await?;
            send(&task, &out, number(3)).await?;
            Err(failure)
        })
    });
    w.done(async |task| {
        let mut reader = Reader::open(w.stream(task, block));
        for e in ["1", "2", "3", "Bad", "end"] {
            assert_eq!(seen(&reader.read(task).await), e);
        }
        Ok(())
    });
    assert!(w.lines.take().is_empty());
}

/// If the reader has gone, the failure is logged once: whether the producer
/// fails before that or after it.
#[test]
fn a_failure_that_nobody_reads_is_logged_once() {
    let w = World::new();
    let v = w.clone();
    let block = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            send(&task, &sink_of(&given), number(1)).await?;
            Err(v.bad(&task))
        })
    });
    // It has failed, and the reader does not come to that.
    w.done(async |task| {
        let mut reader = Reader::open(w.stream(task, block));
        assert_eq!(seen(&reader.read(task).await), "1");
        nap(task, 5).await?;
        assert_eq!(task.runtime().live_tasks(), 1);
        assert!(w.lines.all().is_empty());
        drop(reader);
        assert_eq!(w.lines.take(), ["logged error Bad"]);
        Ok(())
    });
    assert!(w.lines.take().is_empty());
    // It fails in the time that it is given to end.
    let v = w.clone();
    let block = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            send(&task, &sink_of(&given), number(1)).await?;
            let _signal = nap(&task, 50).await;
            Err(v.bad(&task))
        })
    });
    w.done(async |task| {
        let mut reader = Reader::open(w.stream(task, block));
        assert_eq!(seen(&reader.read(task).await), "1");
        nap(task, 5).await?;
        drop(reader);
        Ok(())
    });
    assert_eq!(w.lines.take(), ["logged error Bad"]);
}

/// A producer that ends by a signal which is not its reader's, and one that is
/// dropped at its limit: the reader does not wait for ever (*interim*).
#[test]
fn a_reader_is_told_of_a_producer_that_was_stopped() {
    let w = World::new();
    for (hears_it, by_next) in [(true, true), (false, true), (true, false), (false, false)] {
        let v = w.clone();
        let block = w.code(move |task, given| {
            let told = Told(v.lines.clone(), "the block");
            Box::pin(async move {
                let _told = told;
                let out = sink_of(&given);
                send(&task, &out, number(1)).await?;
                task.signals().raise(SignalKind::Cancel);
                if !hears_it {
                    task.sleep(ms(1_000_000)).await;
                }
                send(&task, &out, number(2)).await
            })
        });
        let sim = w.builder().runtime(|r| r.grace(ms(20))).build();
        let end = w.turn(&sim, async |task| {
            let mut reader = Reader::open(w.stream(task, block));
            assert_eq!(seen(&reader.read(task).await), "1");
            // This one finds it, or waits until then.
            let read = match by_next {
                true => next(task, &mut reader).await,
                false => reader.read(task).await,
            };
            assert_eq!(seen(&read), "Cancel");
            assert_eq!(task.signals().unwinding(), Some(SignalKind::Cancel));
            assert_eq!(sim.elapsed(), ms(if hears_it { 0 } else { 20 }));
            assert_eq!(seen(&reader.read(task).await), "end");
            Ok(())
        });
        assert_eq!(end, TurnEnd::Value(()));
        assert_eq!(w.lines.take(), ["the block is dropped"]);
    }
}

/// A signal of the producer's is no failure of anybody's.
#[test]
fn a_signal_is_logged_nowhere() {
    let w = World::new();
    let block = w.sends("p", 1..);
    w.done(async |task| {
        for _ in 0..3 {
            let mut reader = Reader::open(w.stream(task, block));
            reader.read(task).await?;
        }
        Ok(())
    });
    let lines = w.lines.take();
    assert!(lines.iter().all(|l| l.starts_with("p: ")), "{lines:?}");
}

// ── §16.2(5): the run that is abandoned ────────────────────────────────────

/// What a block that runs again has started is stopped with it: a producer of a
/// stream that was first read in it.
#[test]
fn a_producer_ends_with_the_run_that_started_it() {
    let w = World::new();
    let block = w.sends("p", 1..);
    w.done(async |task| {
        let before = w.stream(task, block);
        let mut started_before = Reader::open(w.stream(task, block));
        assert_eq!(seen(&started_before.read(task).await), "1");
        let mark = task.mark();
        let mut reader = Reader::open(w.stream(task, block));
        assert_eq!(seen(&reader.read(task).await), "1");
        assert_eq!(seen(&reader.read(task).await), "2");
        nap(task, 5).await?;
        assert_eq!(task.runtime().live_tasks(), 3);
        w.lines.take();
        mark.take_back().await;
        assert_eq!(task.runtime().live_tasks(), 2);
        assert_eq!(w.lines.take(), ["p: 3 fails, Cancel"]);
        // The other goes on, and one that was not read can still be.
        assert_eq!(seen(&started_before.read(task).await), "2");
        let mut unread = Reader::open(before);
        assert_eq!(seen(&unread.read(task).await), "1");
        // Whoever still has the reader of that run hears of the signal.
        assert_eq!(seen(&reader.read(task).await), "Cancel");
        assert_eq!(seen(&reader.read(task).await), "end");
        Ok(())
    });
}
