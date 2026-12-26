//! Three things that can happen to a stream, each in every order in which the
//! tasks can take their steps. The items are objects, so that one which is not
//! given back shows in the counts of the region.

mod stream_support;
mod task_support;

use ryo_rt::abi::{CallArg, Failure};
use ryo_rt::stream::{Reader, natives};
use ryo_rt::task::testing::Orders;
use ryo_rt::task::{Task, TurnEnd, TurnKind};
use stream_support::*;
use task_support::{failed, ms, nothing_is_left};

/// Runs `body` in a turn that is over as soon as `body` is. Its producers end
/// with it, and nothing is left then.
fn at_once(
    w: &World,
    orders: &Orders,
    body: impl for<'r> AsyncFnOnce(&Task<'r>) -> Result<(), Failure<'r>>,
) -> TurnEnd<()> {
    let sim = w.sim_with(orders);
    let turn = sim.runtime().turn(TurnKind::Test);
    let end = sim.block_on(turn.run([], async |task: Task<'_>, []| body(&task).await));
    nothing_is_left(&sim);
    end
}

/// A block that sends `name` and a number so many times, then waits until it is
/// stopped, and says by what.
fn sends_until_stopped(w: &World, name: &'static str, items: usize) -> u32 {
    let v = w.clone();
    w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            let send_all = async {
                for n in 1..=items {
                    let item = text(&task, &format!("{name}{n}"));
                    send(&task, &sink_of(&given), item).await?;
                }
                nap(&task, 1_000_000).await
            };
            let failure = send_all.await.unwrap_err();
            v.say(format!("{name}: {}", shown(&failure)));
            Err(failure)
        })
    })
}

/// The reader fails while the producer waits in a `send`, and the producer has
/// deferred code, which waits and sends.
#[test]
fn a_reader_fails_and_the_producer_has_deferred_code() {
    let w = World::new();
    let v = w.clone();
    let block = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            let out = sink_of(&given);
            send(&task, &out, text(&task, "one")).await?;
            let live = held(&task).0;
            let item = text(&task, "two");
            let sent = send(&task, &out, item).await;
            // Its item is given back by now, and the first may be as well.
            assert!(held(&task).0 <= live);
            let Err(failure) = sent else {
                panic!("nobody reads it");
            };
            v.say(format!("the send: {}", shown(&failure)));
            // `defer { sleep(5ms); out.send("three") }`, whose failure is not
            // the block's but a line in the log.
            v.say("deferred");
            nap(&task, 5).await?;
            if let Err(failure) = send(&task, &out, text(&task, "three")).await {
                task.log(&failure);
            }
            v.say("deferred code is over");
            Err(failure)
        })
    });
    // The reader has deferred code too, which may wait as long as that of the
    // producer: then either can be the first to go on.
    let reads = async |task: &Task<'_>, waits: u64| {
        let mut reader = Reader::open(w.texts(task, block));
        assert_eq!(seen(&next(task, &mut reader).await), "one");
        drop(reader);
        w.say("the reader fails");
        task.sleep(ms(waits)).await;
    };
    let expected = [
        "the reader fails",
        "the send: Cancel",
        "deferred",
        "logged signal Cancel",
        "deferred code is over",
    ];
    for waits in [0, 5, 10] {
        orders(1_000, |orders| {
            let end = at_once(&w, orders, async |task| {
                reads(task, waits).await;
                Err(w.bad(task))
            });
            assert_eq!(end, failed("Bad"));
            assert_eq!(w.lines.take(), expected);
        });
        // And again, to look at the counts of the region.
        orders(1_000, |orders| {
            let end = w.turn(&w.sim_with(orders), async |task| {
                reads(task, waits).await;
                Ok(())
            });
            assert_eq!(end, TurnEnd::Value(()));
            assert_eq!(w.lines.take(), expected);
        });
    }
}

/// `merge(merge(a, b), c)`, and `b` fails after its first item.
#[test]
fn one_of_three_merged_streams_fails() {
    let w = World::new();
    // They come to an end of their items, since an order in which `b` is passed
    // over for ever is one too.
    let a = sends_until_stopped(&w, "a", 2);
    let c = sends_until_stopped(&w, "c", 1);
    let v = w.clone();
    let b = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            send(&task, &sink_of(&given), text(&task, "b1")).await?;
            Err(v.bad(&task))
        })
    });
    let (mut ran, mut longest) = ([0; 3], 0);
    let all = orders(20_000, |orders| {
        let sim = w.sim_with(orders);
        let end = w.turn(&sim, async |task| {
            let inner = w.merge_texts(task, &w.texts(task, a), &w.texts(task, b));
            let s = w.merge_texts(task, &inner, &w.texts(task, c));
            drop(inner);
            let mut reader = Reader::open(s);
            let mut given = Vec::new();
            let failure = loop {
                match next(task, &mut reader).await {
                    Ok(item) => given.push(item.expect("it has no end yet")),
                    Err(failure) => break failure,
                }
            };
            assert_eq!(shown(&failure), "Bad");
            assert_eq!(seen(&next(task, &mut reader).await), "end");
            settle(task).await;
            assert_eq!(seen(&reader.read(task).await), "end");
            // What was given stays so: each side's in its order, and that of `b`
            // among them.
            let given: Vec<_> = given.into_iter().map(|v| seen(&Ok(Some(v)))).collect();
            for name in ["a", "b", "c"] {
                let its: Vec<_> = given.iter().filter(|s| s.starts_with(name)).collect();
                for (n, s) in its.into_iter().enumerate() {
                    assert_eq!(*s, format!("{name}{}", n + 1), "{given:?}");
                }
            }
            assert_eq!(given.iter().filter(|s| *s == "b1").count(), 1);
            // The failure takes its turn like an item, once `b` has run.
            longest = longest.max(given.len());
            Ok(())
        });
        assert_eq!(end, TurnEnd::Value(()));
        let mut lines = w.lines.take();
        lines.sort_unstable();
        // They have started in the order written. One that had not begun when
        // it was cancelled has not run at all.
        let expected: Vec<_> = [("1+0", "a: Cancel"), ("1+2", "c: Cancel")]
            .into_iter()
            .filter(|(turn, _)| sim.counts(turn).0 > 0)
            .map(|(_, line)| line)
            .collect();
        assert_eq!(lines, expected);
        ran[expected.len()] += 1;
    });
    // Everything else can come before the failure, and either of the two others
    // can be too late to begin, or both.
    assert!((longest == 4 && ran.iter().all(|&n| n > 0)) || !all);
}

/// `take(1)` of a producer without an end.
#[test]
fn one_item_of_an_endless_stream_is_taken() {
    let w = World::new();
    let endless = sends_until_stopped(&w, "p", usize::MAX);
    orders(1_000, |orders| {
        let sim = w.sim_with(orders);
        let end = w.turn(&sim, async |task| {
            let one = number(1);
            let s = w.texts(task, endless);
            let args = [CallArg::owned(&s), CallArg::value(&one)];
            let s = made(op::<natives::Take>(task, &args, w.ids.texts))?;
            let mut reader = Reader::open(s);
            assert_eq!(seen(&next(task, &mut reader).await), "p1");
            // It is stopped by now, though the reader is still there.
            settle(task).await;
            assert_eq!(w.lines.take(), ["p: Cancel"]);
            assert_eq!(seen(&next(task, &mut reader).await), "end");
            assert_eq!(seen(&reader.read(task).await), "end");
            assert_eq!(task.runtime().live_tasks(), 1);
            Ok(())
        });
        assert_eq!(end, TurnEnd::Value(()));
        // The second read has started nothing.
        assert!(sim.counts("1+0").0 > 0);
        assert_eq!(sim.counts("1+1").0, 0);
        assert!(w.lines.take().is_empty());
    });
}
