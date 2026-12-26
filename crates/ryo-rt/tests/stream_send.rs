//! How an item gets from a producer to its reader (§16.2(3)): several senders,
//! waits that are dropped on either side, senders of another turn, and senders
//! that come too late.

mod stream_support;
mod task_support;

use std::future::{Future, poll_fn};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use ryo_rt::abi::{CallArg, Completion, Failure, FaultKind, HeldFuture, Owned, SignalKind, Value};
use ryo_rt::stream::{Producer, Reader, Sender, from_producer, natives};
use ryo_rt::task::{Task, TurnEnd, TurnKind};
use stream_support::*;
use task_support::ms;

/// Polls `future` once, and says whether it is still to be waited for.
async fn begin(future: &mut (impl Future + Unpin)) -> bool {
    poll_fn(|cx| Poll::Ready(std::pin::Pin::new(&mut *future).poll(cx).is_pending())).await
}

fn came_of(sent: &Result<(), Failure<'_>>) -> String {
    sent.as_ref().map_or_else(shown, |()| "sent".to_owned())
}

/// Lets `future` begin with a waker that wakes nobody, as in a task that is
/// done with it before it goes on in another.
fn begin_elsewhere(future: &mut (impl Future + Unpin)) {
    let mut cx = Context::from_waker(Waker::noop());
    assert!(std::pin::Pin::new(future).poll(&mut cx).is_pending());
}

// ── One item ───────────────────────────────────────────────────────────────

/// The reader gets the object itself, and no copy: whether it has waited for it
/// or has found it waiting.
#[test]
fn an_item_is_handed_over_as_it_is() {
    let w = World::new();
    w.done(async |task| {
        let Value::Obj(object) = text(task, "one") else {
            unreachable!()
        };
        let sends = SendsTwice(object.clone());
        let ty = &task.descs()[w.ids.texts];
        let s = task.with_cx(|cx| from_producer(cx, ty, sends)).unwrap();
        let mut reader = Reader::open(s);
        for _ in 0..2 {
            let read = reader.read(task).await?;
            let Some(Value::Obj(item)) = read else {
                panic!("{read:?}")
            };
            assert!(item.val().ptr_eq(object.val()));
        }
        Ok(())
    });
}

/// Whoever waits last is woken, on either side.
#[test]
fn a_wait_can_go_on_in_another_task() {
    let w = World::new();
    w.done(async |task| {
        let s = rust_stream(&w, task, |task, out| {
            Box::pin(async move {
                task.sleep(ms(5)).await;
                out.send(&task, number(1)).await?;
                let mut sent = Box::pin(out.send(&task, number(2)));
                begin_elsewhere(&mut sent);
                sent.await?;
                out.send(&task, number(3)).await
            })
        });
        let mut reader = Reader::open(s);
        begin_elsewhere(&mut poll_fn(|cx| reader.poll_next(task, cx)));
        assert_eq!(seen(&reader.read(task).await), "1");
        nap(task, 5).await?;
        assert_eq!(seen(&reader.read(task).await), "2");
        assert_eq!(seen(&reader.read(task).await), "3");
        Ok(())
    });
}

/// What was handed over to a read that was given up is freed when the reader
/// goes, however long its producer takes to end.
#[test]
fn an_item_that_nobody_reads_goes_with_the_reader() {
    let w = World::new();
    let block = w.code(|task, given| {
        Box::pin(async move {
            let item = text(&task, "one");
            send(&task, &sink_of(&given), item).await?;
            // Not a wait of the task, so it goes on when the reader has gone.
            task.sleep(ms(20)).await;
            Ok(())
        })
    });
    w.done(async |task| {
        let mut reader = Reader::open(w.texts(task, block));
        poll_once(task, &mut reader).await;
        nap(task, 5).await?;
        let before = held(task);
        drop(reader);
        assert_eq!(held(task), (before.0 - 1, before.1));
        assert_eq!(task.runtime().live_tasks(), 2);
        Ok(())
    });
}

// ── Several senders ────────────────────────────────────────────────────────

/// Two branches of a producer send. Each keeps its own order, and whoever came
/// first is served first.
#[test]
fn branches_that_send_queue_up() {
    let w = World::new();
    let v = w.clone();
    let both = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            let branch = |from: i64| {
                let f = v.code(move |task, given| {
                    Box::pin(async move {
                        for n in from..from + 3 {
                            send(&task, &given.captured(0), number(n)).await?;
                        }
                        Ok(())
                    })
                });
                v.closure(&task, v.ids.unit_with_sink, f, vec![sink_of(&given)])
            };
            let (a, b) = (branch(10), branch(20));
            beside(&task, &a, &b).await
        })
    });
    let all = w.done(async |task| Ok(read_all(task, w.stream(task, both)).await));
    assert_eq!(all, ["10", "11", "20", "12", "21", "22", "end"]);
    // In whatever order they run, none is lost, none comes twice, and each
    // branch keeps its own.
    let mut seen_first = Vec::new();
    let all_orders = orders(5_000, |orders| {
        let all = w.turn(&w.sim_with(orders), async |task| {
            Ok(read_all(task, w.stream(task, both)).await)
        });
        let TurnEnd::Value(all) = all else {
            panic!("{all:?}");
        };
        assert_eq!(all.last().unwrap(), "end");
        for of in ["1", "2"] {
            let its: Vec<_> = all.iter().filter(|n| n.starts_with(of)).collect();
            assert_eq!(
                its,
                [&format!("{of}0"), &format!("{of}1"), &format!("{of}2")]
            );
        }
        assert_eq!(all.len(), 7);
        if !seen_first.contains(&all[0]) {
            seen_first.push(all[0].clone());
        }
    });
    // Either can be the first.
    assert!(seen_first.len() == 2 || !all_orders);
}

/// Whoever stops waiting leaves the queue with its item, from any place in it, and
/// the others move up.
#[test]
fn a_sender_that_gives_up_takes_its_item_back() {
    let w = World::new();
    for dropped in 0..3 {
        let v = w.clone();
        w.done(async |task| {
            let s = rust_stream(&w, task, move |task, out| {
                Box::pin(async move {
                    // The first is read at once. Three more wait.
                    out.send(&task, number(0)).await?;
                    let mut waits: Vec<_> = (1..=3)
                        .map(|n| Some(Box::pin(out.send(&task, number(n)))))
                        .collect();
                    for wait in waits.iter_mut().flatten() {
                        assert!(begin(wait).await);
                    }
                    waits[dropped] = None;
                    for wait in waits.into_iter().flatten() {
                        wait.await?;
                    }
                    v.say("all are sent");
                    Ok(())
                })
            });
            let all = read_all(task, s).await;
            let expected = ["0", "1", "2", "3", "end"];
            let expected: Vec<_> = expected
                .into_iter()
                .filter(|&n| n != (dropped + 1).to_string())
                .collect();
            assert_eq!(all, expected);
            Ok(())
        });
        assert_eq!(w.lines.take(), ["all are sent"]);
    }
}

/// The items are objects with counts here, which go back with the wait.
#[test]
fn an_item_that_is_taken_back_is_given_back() {
    let w = World::new();
    w.done(async |task| {
        let s = texts(&w, task, move |task, out| {
            Box::pin(async move {
                out.send(&task, text(&task, "a")).await?;
                let mut wait = Box::pin(out.send(&task, text(&task, "b")));
                assert!(begin(&mut wait).await);
                let live = held(&task).0;
                drop(wait);
                assert_eq!(held(&task).0, live - 1);
                out.send(&task, text(&task, "c")).await
            })
        });
        assert_eq!(read_all(task, s).await, ["a", "c", "end"]);
        Ok(())
    });
}

fn texts<'r>(
    w: &World,
    task: &Task<'r>,
    f: impl for<'x> FnOnce(Task<'x>, Sender<'x>) -> HeldFuture<'x, ()> + 'static,
) -> Owned<'r> {
    let ty = w.ids.texts;
    let does = Does::new(f);
    task.with_cx(|cx| from_producer(cx, &cx.descs()[ty], does))
        .unwrap()
}

// ── A read that is given up ────────────────────────────────────────────────

/// The reader sets itself a limit for each item, and stops waiting when that is
/// over. The next read gets what has come in between.
#[test]
fn a_read_that_is_given_up_loses_nothing() {
    let w = World::new();
    let block = w.code(|task, given| {
        Box::pin(async move {
            for n in 1..=4 {
                nap(&task, 10).await?;
                send(&task, &sink_of(&given), number(n)).await?;
            }
            Ok(())
        })
    });
    w.done(async |task| {
        let mut reader = Reader::open(w.stream(task, block));
        let mut all = Vec::new();
        let mut given_up = 0;
        loop {
            let read = {
                let mut timer = pin!(task.sleep(ms(3)));
                let mut read = pin!(reader.read(task));
                poll_fn(|cx| {
                    if let Poll::Ready(read) = read.as_mut().poll(cx) {
                        return Poll::Ready(Some(read));
                    }
                    timer.as_mut().poll(cx).map(|()| None)
                })
                .await
            };
            match read {
                Some(read) => {
                    all.push(seen(&read));
                    if all.last().unwrap() == "end" {
                        break;
                    }
                }
                None => given_up += 1,
            }
        }
        assert_eq!(all, ["1", "2", "3", "4", "end"]);
        assert!(given_up > 8, "{given_up}");
        Ok(())
    });
}

/// The item was handed over after the wait was dropped, and the sender is done:
/// it goes to the next read all the same, whichever way that asks.
#[test]
fn an_item_handed_over_meanwhile_is_for_the_next_read() {
    let w = World::new();
    let block = w.sends("p", [1, 2]);
    for by_next in [true, false] {
        w.done(async |task| {
            let mut reader = Reader::open(w.stream(task, block));
            poll_once(task, &mut reader).await;
            nap(task, 5).await?;
            assert_eq!(w.lines.take(), ["p: 1 is sent"]);
            // And one that `next` has left behind is not lost either.
            let mut all = Vec::new();
            for _ in 0..3 {
                all.push(if by_next {
                    seen(&next(task, &mut reader).await)
                } else {
                    seen(&reader.read(task).await)
                });
            }
            assert_eq!(all, ["1", "2", "end"]);
            Ok(())
        });
        w.lines.take();
    }
}

/// The wait of a `for` step that is over, or was dropped, leaves its item with
/// the reader.
#[test]
fn a_step_whose_wait_is_dropped_loses_nothing() {
    use ryo_rt::stream::Next;
    let w = World::new();
    let block = w.sends("p", [1, 2]);
    w.done(async |task| {
        let mut reader = Reader::open(w.stream(task, block));
        let Next::Wait(wait) = task.with_cx(|cx| reader.next(cx)) else {
            panic!("nothing is there yet");
        };
        // Over, and the reader is not asked by `next` but by a read.
        assert!(matches!(
            task.wait(wait).await,
            Completion::Ready(Value::Void)
        ));
        assert_eq!(seen(&reader.read(task).await), "1");
        nap(task, 5).await?;
        assert_eq!(seen(&next(task, &mut reader).await), "2");
        let Next::Wait(mut wait) = task.with_cx(|cx| reader.next(cx)) else {
            panic!("the producer has not run yet");
        };
        assert!(begin(&mut wait).await);
        drop(wait);
        assert_eq!(seen(&next(task, &mut reader).await), "end");
        assert!(matches!(task.with_cx(|cx| reader.next(cx)), Next::End));
        Ok(())
    });
}

/// The same if a future of Rust's asks next, by [`Reader::poll_next`].
#[test]
fn what_a_step_has_got_is_there_for_a_poll() {
    use ryo_rt::stream::Next;
    let w = World::new();
    // An item, and that there is none.
    for (items, expected) in [(1, "1"), (0, "end")] {
        let block = w.sends("p", 1..=items);
        w.done(async |task| {
            let mut reader = Reader::open(w.stream(task, block));
            let Next::Wait(wait) = task.with_cx(|cx| reader.next(cx)) else {
                panic!("nothing is there until the producer runs");
            };
            task.wait(wait).await;
            let read = poll_fn(|cx| match reader.poll_next(task, cx) {
                Poll::Ready(read) => Poll::Ready(read),
                Poll::Pending => panic!("the wait is over"),
            });
            assert_eq!(seen(&read.await), expected);
            assert_eq!(seen(&reader.read(task).await), "end");
            Ok(())
        });
    }
}

// ── Another turn's sender ──────────────────────────────────────────────────

/// A turn inside the producer sends. Its region ends before the stream, so what
/// the reader gets is a copy.
#[test]
fn an_item_of_a_turn_inside_is_copied() {
    let w = World::new();
    let block = w.code(|task, given| {
        Box::pin(async move {
            let inside = task.inner_turn(TurnKind::Test);
            let sink = sink_of(&given);
            let end = inside
                .run([sink], async |inner: Task<'_>, [sink]| {
                    for s in ["one", "two"] {
                        send(&inner, &sink, text(&inner, s)).await?;
                    }
                    Ok(())
                })
                .await;
            assert_eq!(end, TurnEnd::Value(()));
            nap(&task, 5).await
        })
    });
    w.done(async |task| {
        let block = w.closure(task, w.ids.block, block, vec![]);
        let made = made(op::<natives::Make>(
            task,
            &[CallArg::owned(&block)],
            w.ids.texts,
        ));
        let mut reader = Reader::open(made?);
        let one = reader.read(task).await?.unwrap();
        let two = reader.read(task).await?.unwrap();
        // The turn inside is over by now, and its region is gone.
        assert_eq!(seen(&reader.read(task).await), "end");
        for (item, s) in [(&one, "one"), (&two, "two")] {
            let Value::Obj(item) = item else {
                panic!("{item:?}");
            };
            assert_eq!(item.val().str(), Some(s));
        }
        Ok(())
    });
}

/// What cannot be copied is a fault of the `send`, and the stream goes on
/// (*interim*).
#[test]
fn an_item_that_cannot_leave_its_turn_is_a_fault() {
    let w = World::new();
    let v = w.clone();
    let block = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            let inside = task.inner_turn(TurnKind::Test);
            let end = inside.run([sink_of(&given)], async |inner: Task<'_>, [sink]| {
                let unread = v.stream(&inner, 0);
                let sent = send(&inner, &sink, Value::Obj(unread)).await;
                Ok(kind_of(&sent.unwrap_err()))
            });
            assert_eq!(end.await, TurnEnd::Value(FaultKind::Internal));
            Ok(())
        })
    });
    w.done(async |task| {
        let block = w.closure(task, w.ids.block, block, vec![]);
        let ty = w.ids.streams;
        let made = made(op::<natives::Make>(task, &[CallArg::owned(&block)], ty));
        assert_eq!(read_all(task, made?).await, ["end"]);
        Ok(())
    });
}

/// An item that waits is dropped with the turn inside that sends it.
#[test]
fn a_turn_inside_that_is_stopped_takes_its_item_back() {
    let w = World::new();
    let block = w.code(|task, given| {
        Box::pin(async move {
            let inside = task.inner_turn(TurnKind::Test).timeout(ms(5));
            let end: TurnEnd<()> = inside
                .run([sink_of(&given)], async |inner: Task<'_>, [sink]| {
                    for s in ["one", "two", "three"] {
                        send(&inner, &sink, text(&inner, s)).await?;
                    }
                    unreachable!("nobody asks for the last");
                })
                .await;
            let limit = ryo_rt::task::TurnFailure::Signal(SignalKind::Deadline);
            assert_eq!(end, TurnEnd::Failed(limit));
            send(&task, &sink_of(&given), text(&task, "four")).await
        })
    });
    w.done(async |task| {
        let block = w.closure(task, w.ids.block, block, vec![]);
        let made = made(op::<natives::Make>(
            task,
            &[CallArg::owned(&block)],
            w.ids.texts,
        ));
        let mut reader = Reader::open(made?);
        assert_eq!(seen(&reader.read(task).await), "one");
        nap(task, 20).await?;
        assert_eq!(seen(&reader.read(task).await), "four");
        assert_eq!(seen(&reader.read(task).await), "end");
        Ok(())
    });
}

// ── Those who come too late ────────────────────────────────────────────────

/// A block that sends 10, 11 and 12 into the sink it captures, whatever comes of
/// that, and then 0 into its own.
fn sends_elsewhere(w: &World) -> u32 {
    let v = w.clone();
    w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            for n in [10, 11, 12] {
                let sent = send(&task, &given.captured(0), number(n)).await;
                v.say(format!("{n}: {}", came_of(&sent)));
            }
            send(&task, &sink_of(&given), number(0)).await
        })
    })
}

/// One producer sends into the stream of another, whose reader goes. Nobody
/// stops the one that sends, so that is a fault of its own (*interim*): for the
/// item that waits and for the one after that.
#[test]
fn a_sender_that_goes_on_without_a_reader_has_a_fault() {
    let w = World::new();
    let other = sends_elsewhere(&w);
    let v = w.clone();
    let lends = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            let f = v.closure(&task, v.ids.block_with_sink, other, vec![sink_of(&given)]);
            let mut reader = Reader::open(v.stream_of(&task, &f));
            let read = reader.read(&task).await;
            v.say(format!("the lender: {}", seen(&read)));
            // Deferred code: the other has ended by itself.
            v.say(format!("then: {}", seen(&reader.read(&task).await)));
            read.map(|_| ())
        })
    });
    w.done(async |task| {
        let mut reader = Reader::open(w.stream(task, lends));
        assert_eq!(seen(&reader.read(task).await), "10");
        nap(task, 5).await?;
        drop(reader);
        Ok(())
    });
    let mut lines = w.lines.take();
    // The two run beside each other.
    lines.sort_unstable();
    let expected = [
        "10: sent",
        "11: internal",
        "12: internal",
        "the lender: Cancel",
        "then: 0",
    ];
    assert_eq!(lines, expected);
}

/// A producer that does not hear of its reader's end where it waits is told by
/// the next `send`, and unwinds from then on. That is no failure to log.
#[test]
fn a_send_tells_of_a_reader_that_has_gone() {
    let w = World::new();
    let lines = w.lines.clone();
    w.done(async |task| {
        let s = rust_stream(&w, task, move |task, out| {
            Box::pin(async move {
                out.send(&task, number(1)).await?;
                // Not a wait of the task, so no signal ends it.
                task.sleep(ms(5)).await;
                assert_eq!(task.signals().unwinding(), None);
                let sent = out.send(&task, number(2)).await;
                assert_eq!(task.signals().unwinding(), Some(SignalKind::Cancel));
                lines.say(came_of(&sent));
                sent
            })
        });
        let mut reader = Reader::open(s);
        assert_eq!(seen(&reader.read(task).await), "1");
        Ok(())
    });
    assert_eq!(w.lines.take(), ["Cancel"]);
}

/// The block has ended, and a turn that it started still has its sink: the item
/// that waits and the one after that have a fault, and the reader gets neither
/// (*interim*).
#[test]
fn a_sink_ends_with_its_block() {
    let w = World::new();
    let v = w.clone();
    let lends = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            let _runs_on = task.continuation().start(|other| async move {
                for n in [10, 11, 12] {
                    let sent = send(&other, &sink_of(&given), number(n)).await;
                    v.say(format!("{n}: {}", came_of(&sent)));
                }
                // And it keeps nothing alive.
                assert!(!ryo_rt::handle::is_open(sink_of(&given).val()));
                Ok(())
            });
            nap(&task, 5).await
        })
    });
    w.done(async |task| {
        let mut reader = Reader::open(w.stream(task, lends));
        assert_eq!(seen(&reader.read(task).await), "10");
        nap(task, 10).await?;
        assert_eq!(seen(&reader.read(task).await), "end");
        Ok(())
    });
    assert_eq!(w.lines.take(), ["10: sent", "11: internal", "12: internal"]);
}

/// The same for what a producer in Rust is given.
#[test]
fn a_sender_ends_with_the_run_of_its_producer() {
    let w = World::new();
    let v = w.clone();
    w.done(async |task| {
        let s = rust_stream(&w, task, move |task, out| {
            Box::pin(async move {
                let _runs_on = task.continuation().start(|other| async move {
                    for n in [10, 11, 12] {
                        let sent = out.send(&other, number(n)).await;
                        v.say(format!("{n}: {}", came_of(&sent)));
                    }
                    Ok(())
                });
                nap(&task, 5).await
            })
        });
        let mut reader = Reader::open(s);
        assert_eq!(seen(&reader.read(task).await), "10");
        nap(task, 10).await?;
        assert_eq!(seen(&reader.read(task).await), "end");
        Ok(())
    });
    assert_eq!(w.lines.take(), ["10: sent", "11: internal", "12: internal"]);
}

/// What a `send` in deferred code comes to once the reader has gone: the signal
/// at once, however often it is tried, and whether it waits in between.
#[test]
fn deferred_code_that_sends_does_not_hang() {
    let w = World::new();
    let v = w.clone();
    let block = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            let out = sink_of(&given);
            send(&task, &out, number(1)).await?;
            let stopped = nap(&task, 1_000).await;
            for n in 2..=3 {
                v.say(format!(
                    "{n}: {}",
                    came_of(&send(&task, &out, number(n)).await)
                ));
                nap(&task, 5).await?;
            }
            stopped
        })
    });
    w.done(async |task| {
        let mut reader = Reader::open(w.stream(task, block));
        assert_eq!(seen(&reader.read(task).await), "1");
        nap(task, 5).await?;
        Ok(())
    });
    assert_eq!(w.lines.take(), ["2: Cancel", "3: Cancel"]);
}

/// The same of a [`Sender`], also for a turn that is being stopped: its reader
/// may still be there, so the send came too late all the same (*interim*).
#[test]
fn a_sender_ends_with_its_producer_for_one_that_is_stopped() {
    let w = World::new();
    let lines = w.lines.clone();
    w.done(async |task| {
        let s = rust_stream(&w, task, move |task, out| {
            Box::pin(async move {
                let other = task.continuation().start(|other| async move {
                    let slept = nap(&other, 50).await;
                    // Its deferred code.
                    assert!(other.signals().unwinding().is_some());
                    let sent = out.send(&other, number(1)).await;
                    lines.say(came_of(&sent));
                    slept
                });
                nap(&task, 5).await?;
                other.cancel();
                Ok(())
            })
        });
        let mut reader = Reader::open(s);
        poll_once(task, &mut reader).await;
        nap(task, 10).await?;
        assert_eq!(seen(&reader.read(task).await), "end");
        Ok(())
    });
    assert_eq!(w.lines.take(), ["internal"]);
}

/// The reader goes while two branches of the producer wait: both are stopped.
#[test]
fn branches_that_wait_are_stopped_with_their_producer() {
    let w = World::new();
    let v = w.clone();
    let branch = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            for n in 1.. {
                let sent = send(&task, &given.captured(0), number(n)).await;
                if sent.is_err() {
                    v.say(came_of(&sent));
                    return sent;
                }
            }
            Ok(())
        })
    });
    let v = w.clone();
    let both = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            let sink = || vec![sink_of(&given)];
            let a = v.closure(&task, v.ids.unit_with_sink, branch, sink());
            let b = v.closure(&task, v.ids.unit_with_sink, branch, sink());
            beside(&task, &a, &b).await
        })
    });
    w.done(async |task| {
        let mut reader = Reader::open(w.stream(task, both));
        for _ in 0..4 {
            assert!(reader.read(task).await?.is_some());
        }
        nap(task, 5).await
    });
    assert_eq!(w.lines.take(), ["Cancel", "Cancel"]);
}

/// Sends the object that it has twice.
struct SendsTwice<'t>(Owned<'t>);

impl Producer for SendsTwice<'_> {
    fn run<'r>(self: Box<Self>, task: Task<'r>, out: Sender<'r>) -> HeldFuture<'r, ()>
    where
        Self: 'r,
    {
        let object: Owned<'r> = self.0;
        Box::pin(async move {
            out.send(&task, Value::Obj(object.clone())).await?;
            out.send(&task, Value::Obj(object)).await
        })
    }
}
