//! Streams for whoever writes Rust: what a `Source` and a `Producer` can rely
//! on, what they owe, the hook of the producers' turns, and the records of the
//! natives.

mod stream_support;
mod task_support;

use std::any::{Any, TypeId};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::{Future, poll_fn, ready};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::LazyLock;
use std::task::{Context, Poll};

use ryo_rt::abi::testing::TestHost;
use ryo_rt::abi::{
    CallArg, CallTypes, Called, Completion, Due, Effect, Failure, Fault, FaultKind, FormType,
    HeldEffects, HeldFuture, HeldStep, Mark, Message, NativeCx, Owned, ParamForm, PlainEffects,
    Recorded, ResultForm, SignalKind, TypeArg, Value, check_forms,
};
use ryo_rt::desc::{DescId, DescTable, Ret, TyRef};
use ryo_rt::layout::{ScalarKind, Slot};
use ryo_rt::stream::{
    FUNCTIONS, Next, Producer, ProducerTurns, Producers, Read, Reader, Sender, Source, TYPES,
    from_producer, from_source, natives, run_after_commit,
};
use ryo_rt::task::{ContinuationBuilder, Nap, Task, TurnEnd, TurnKind};
use stream_support::*;
use task_support::{ms, nothing_is_left};

// ── What there is ──────────────────────────────────────────────────────────

/// A box of either trait's is itself a source or a producer, and passes for one
/// that lives less long.
#[test]
fn boxed_sources_and_producers_are_ones() {
    fn shorter<'s: 'r, 'r>(s: Box<dyn Source + 's>) -> Box<dyn Source + 'r> {
        s
    }
    fn shorter_too<'s: 'r, 'r>(p: Box<dyn Producer + 's>) -> Box<dyn Producer + 'r> {
        p
    }
    let w = World::new();
    w.done(async |task| {
        let ty = &task.descs()[w.ids.ints];
        let s = task.with_cx(|cx| from_source(cx, ty, shorter(Box::new(Counts(1)))));
        let s = w.take(task, &s.unwrap(), 2)?;
        assert_eq!(read_all(task, s).await, ["1", "2", "end"]);
        let does = Does::new(|task, out| Box::pin(async move { out.send(&task, number(3)).await }));
        let s = task.with_cx(|cx| from_producer(cx, ty, shorter_too(Box::new(does))));
        assert_eq!(read_all(task, s.unwrap()).await, ["3", "end"]);
        Ok(())
    });
}

/// A type that is no stream of the image is a fault, and the source goes.
#[test]
fn only_a_stream_can_be_made() {
    let w = World::new();
    w.done(async |task| {
        for ty in [DescId::INT, w.ids.list, w.ids.sink] {
            let ty = &task.descs()[ty];
            let made = task.with_cx(|cx| from_source(cx, ty, Counts(1)));
            assert_eq!(made.unwrap_err().kind, FaultKind::Internal);
            let does = Does::new(|_, _| Box::pin(ready(Ok(()))));
            let made = task.with_cx(|cx| from_producer(cx, ty, does));
            assert_eq!(made.unwrap_err().kind, FaultKind::Internal);
        }
        // Nor of another image.
        static OTHER: LazyLock<(DescTable, Ids, ())> = LazyLock::new(|| table(|_, _| ()));
        let (descs, ids, ()) = &*OTHER;
        let made = task.with_cx(|cx| from_source(cx, &descs[ids.ints], Counts(1)));
        assert_eq!(made.unwrap_err().kind, FaultKind::Internal);
        Ok(())
    });
}

// ── A source ───────────────────────────────────────────────────────────────

/// Gives what its steps say, and writes down that it was asked.
struct Steps {
    lines: Lines,
    steps: std::vec::IntoIter<Step>,
    nap: Option<Nap>,
}

enum Step {
    Gives(i64),
    Waits(u64),
    Fails,
    Panics,
    /// An item of another type.
    Odd,
    Ends,
}

impl Steps {
    fn new(w: &World, steps: Vec<Step>) -> Steps {
        Steps {
            lines: w.lines.clone(),
            steps: steps.into_iter(),
            nap: None,
        }
    }
}

impl Source for Steps {
    fn poll_next<'r>(&mut self, task: &Task<'r>, cx: &mut Context<'_>) -> Poll<Read<'r>>
    where
        Self: 'r,
    {
        loop {
            if let Some(nap) = &mut self.nap {
                if Pin::new(nap).poll(cx).is_pending() {
                    return Poll::Pending;
                }
                self.nap = None;
            } else {
                self.lines.say("asked");
            }
            return Poll::Ready(match self.steps.next().expect("asked after its end") {
                Step::Gives(n) => Ok(Some(number(n))),
                Step::Waits(time) => {
                    self.nap = Some(task.sleep(ms(time)));
                    continue;
                }
                Step::Fails => Err(Failure::Fault(Fault::new(
                    FaultKind::Encoding,
                    "it is broken",
                ))),
                Step::Panics => panic!("a source that panics"),
                Step::Odd => Ok(Some(text(task, "no number"))),
                Step::Ends => Ok(None),
            });
        }
    }
}

impl Drop for Steps {
    fn drop(&mut self) {
        self.lines.say("dropped");
    }
}

/// It is asked once for each read, starts no turn, and is dropped as soon as it
/// has ended.
#[test]
fn a_source_is_asked_for_each_item() {
    use Step::{Ends, Gives, Waits};
    let w = World::new();
    w.done(async |task| {
        let of = Steps::new(&w, vec![Gives(1), Waits(5), Gives(2), Gives(3), Ends]);
        let s = w.source(task, of);
        nap(task, 5).await?;
        let mut reader = Reader::open(s);
        assert!(w.lines.all().is_empty());
        for e in ["1", "2", "3"] {
            assert_eq!(seen(&next(task, &mut reader).await), e);
            nap(task, 5).await?;
            assert_eq!(w.lines.take(), ["asked"]);
            assert_eq!(task.runtime().live_tasks(), 1);
        }
        assert_eq!(seen(&next(task, &mut reader).await), "end");
        assert_eq!(w.lines.take(), ["asked", "dropped"]);
        assert_eq!(seen(&reader.read(task).await), "end");
        assert!(w.lines.take().is_empty());
        Ok(())
    });
}

/// A failure, a panic and an item of another type end it, and are read once.
#[test]
fn a_source_that_fails_has_ended() {
    let w = World::new();
    for (step, expected) in [
        (Step::Fails, "encoding"),
        (Step::Panics, "internal"),
        (Step::Odd, "internal"),
    ] {
        w.done(async |task| {
            let of = Steps::new(&w, vec![Step::Gives(1), step]);
            let mut reader = Reader::open(w.source(task, of));
            assert_eq!(seen(&reader.read(task).await), "1");
            assert_eq!(seen(&reader.read(task).await), expected);
            assert_eq!(w.lines.take(), ["asked", "asked", "dropped"]);
            assert_eq!(seen(&reader.read(task).await), "end");
            assert_eq!(seen(&next(task, &mut reader).await), "end");
            Ok(())
        });
        assert!(w.lines.take().is_empty());
    }
}

/// A reader that stops, is cancelled or never reads drops it.
#[test]
fn a_source_is_dropped_with_its_reader() {
    use Step::{Gives, Waits};
    let w = World::new();
    let steps = || Steps::new(&w, vec![Gives(1), Waits(1_000), Gives(2)]);
    w.done(async |task| {
        drop(w.source(task, steps()));
        assert_eq!(w.lines.take(), ["dropped"]);
        drop(Reader::open(w.source(task, steps())));
        assert_eq!(w.lines.take(), ["dropped"]);
        let mut reader = Reader::open(w.source(task, steps()));
        assert_eq!(seen(&reader.read(task).await), "1");
        drop(reader);
        assert_eq!(w.lines.take(), ["asked", "dropped"]);
        let mut reader = Reader::open(w.take(task, &w.source(task, steps()), 1)?);
        assert_eq!(seen(&reader.read(task).await), "1");
        assert_eq!(w.lines.take(), ["asked", "dropped"]);
        // In the middle of a wait, which a signal ends.
        let mut reader = Reader::open(w.source(task, steps()));
        assert_eq!(seen(&reader.read(task).await), "1");
        poll_once(task, &mut reader).await;
        task.signals().raise(SignalKind::Cancel);
        assert_eq!(seen(&reader.read(task).await), "Cancel");
        assert_eq!(w.lines.take(), ["asked", "asked"]);
        drop(reader);
        assert_eq!(w.lines.take(), ["dropped"]);
        Ok(())
    });
}

/// Gives 1 and then the end, and panics as it goes.
struct Breaks(bool);

impl Drop for Breaks {
    fn drop(&mut self) {
        panic!("a source that breaks")
    }
}

impl Source for Breaks {
    fn poll_next<'r>(&mut self, _: &Task<'r>, _: &mut Context<'_>) -> Poll<Read<'r>>
    where
        Self: 'r,
    {
        let item = std::mem::take(&mut self.0).then(|| number(1));
        Poll::Ready(Ok(item))
    }
}

/// One that panics when it is dropped is a line in the log. The reader goes on,
/// also the one that reads something else beside it.
#[test]
fn a_source_that_panics_as_it_goes_is_logged() {
    let w = World::new();
    let logged = || {
        let lines = w.lines.take();
        assert_eq!(lines, ["logged fault internal: a source that breaks"]);
    };
    w.done(async |task| {
        // Its reader has gone.
        let mut reader = Reader::open(w.source(task, Breaks(true)));
        assert_eq!(seen(&reader.read(task).await), "1");
        drop(reader);
        logged();
        // It has ended.
        let mut reader = Reader::open(w.source(task, Breaks(true)));
        assert_eq!(seen(&reader.read(task).await), "1");
        assert_eq!(seen(&reader.read(task).await), "end");
        logged();
        // Nobody wants more of it.
        let s = w.take(task, &w.source(task, Breaks(true)), 1)?;
        assert_eq!(read_all(task, s).await, ["1", "end"]);
        logged();
        let s = w.merge(
            task,
            &w.source(task, Breaks(true)),
            &w.source(task, Counts(5)),
        )?;
        let s = w.take(task, &s, 4)?;
        assert_eq!(read_all(task, s).await, ["1", "5", "6", "7", "end"]);
        logged();
        Ok(())
    });
}

/// A source may drop its own reader while it is asked. It goes when it has
/// answered, and not only with the wait.
#[test]
fn a_source_can_drop_its_reader() {
    struct Drops<'t>(Rc<RefCell<Option<Reader<'t>>>>, Told);
    impl Source for Drops<'_> {
        fn poll_next<'r>(&mut self, _: &Task<'r>, _: &mut Context<'_>) -> Poll<Read<'r>>
        where
            Self: 'r,
        {
            assert!(self.0.take().is_some());
            self.1.0.say("asked");
            Poll::Pending
        }
    }
    let w = World::new();
    w.done(async |task| {
        let place = Rc::new(RefCell::new(None));
        let source = Drops(place.clone(), Told(w.lines.clone(), "the source"));
        place.replace(Some(Reader::open(w.source(task, source))));
        let step = task.with_cx(|cx| place.borrow_mut().as_mut().unwrap().next(cx));
        let Next::Wait(mut wait) = step else {
            panic!("{step:?}")
        };
        let polled = poll_fn(|cx| Poll::Ready(wait.as_mut().poll(cx).is_pending()));
        assert!(polled.await);
        assert_eq!(w.lines.take(), ["asked", "the source is dropped"]);
        Ok(())
    });
}

/// A loop over what is always there hears a signal all the same, and lets
/// others run: the read after so many suspends (*interim*).
#[test]
fn a_loop_over_a_ready_source_can_be_stopped() {
    let w = World::new();
    for by_next in [true, false] {
        w.done(async |task| {
            let signals = task.signals();
            let mut reader = Reader::open(w.source(task, Counts(1)));
            // Somebody else cancels it as soon as it runs.
            let _other = task.continuation().start(|_| async move {
                signals.raise(SignalKind::Cancel);
                Ok(())
            });
            let mut items = 0;
            let failure = loop {
                let read = if by_next {
                    next(task, &mut reader).await
                } else {
                    reader.read(task).await
                };
                match read {
                    Ok(Some(_)) => items += 1,
                    Ok(None) => unreachable!("it has no end"),
                    Err(failure) => break failure,
                }
            };
            assert_eq!(shown(&failure), "Cancel");
            assert_eq!(items, 1_000);
            Ok(())
        });
    }
}

/// Waits in between start the count anew, and nothing is lost by it.
#[test]
fn the_yield_of_a_long_loop_loses_nothing() {
    let w = World::new();
    w.done(async |task| {
        let mut reader = Reader::open(w.source(task, Counts(1)));
        for n in 1..=if cfg!(miri) { 1_100 } else { 3_500 } {
            assert_eq!(seen(&reader.read(task).await), n.to_string());
        }
        Ok(())
    });
}

/// Reads the numbers from 1 to `items`, and says how often that had to wait.
async fn waits_of<'r>(task: &Task<'r>, mut reader: Reader<'r>, items: i64) -> u32 {
    let mut waits = 0;
    for n in 1..=items {
        let read = poll_fn(|cx| {
            let polled = reader.poll_next(task, cx);
            waits += u32::from(polled.is_pending());
            polled
        });
        assert_eq!(seen(&read.await), n.to_string());
    }
    waits
}

/// One rest after 1,000 reads that did not wait, and none on account of those
/// that did: from a source, and from senders who all wait already.
#[test]
fn a_long_loop_rests_as_often_as_it_has_to() {
    struct EveryOther(i64, bool);
    impl Source for EveryOther {
        fn poll_next<'r>(&mut self, _: &Task<'r>, cx: &mut Context<'_>) -> Poll<Read<'r>>
        where
            Self: 'r,
        {
            self.1 = !self.1;
            if self.1 {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            self.0 += 1;
            Poll::Ready(Ok(Some(number(self.0))))
        }
    }
    // Miri does the least that has a rest in it.
    let (many, rests) = if cfg!(miri) { (1_001, 1) } else { (3_500, 3) };
    let w = World::new();
    w.done(async |task| {
        let ready = Reader::open(w.source(task, Counts(1)));
        assert_eq!(waits_of(task, ready, many).await, rests);
        let other = Reader::open(w.source(task, EveryOther(0, false)));
        assert_eq!(waits_of(task, other, 1_200).await, 1_200);

        // The first is waited for. After that one waits at each read.
        let s = rust_stream(&w, task, move |task, out| {
            Box::pin(async move {
                let mut sends: Vec<_> = (1..=many)
                    .map(|n| Box::pin(out.send(&task, number(n))))
                    .collect();
                poll_fn(|cx| {
                    sends.retain_mut(|sent| sent.as_mut().poll(cx).is_pending());
                    match sends.is_empty() {
                        true => Poll::Ready(Ok(())),
                        false => Poll::Pending,
                    }
                })
                .await
            })
        });
        let mut reader = Reader::open(s);
        assert_eq!(seen(&reader.read(task).await), "1");
        nap(task, 1).await?;
        let mut waits = 0;
        for n in 2..=many {
            let item = match task.with_cx(|cx| reader.next(cx)) {
                Next::Item(item) => item,
                Next::Wait(wait) => {
                    waits += 1;
                    assert!(matches!(task.wait(wait).await, Completion::Ready(_)));
                    next(task, &mut reader).await?.unwrap()
                }
                other => panic!("{other:?}"),
            };
            assert_eq!(seen(&Ok(Some(item))), n.to_string());
        }
        assert_eq!(waits, rests);
        Ok(())
    });
}

/// It may be woken from another thread.
#[test]
fn a_source_can_be_woken_from_another_thread() {
    struct Thread(Option<std::sync::mpsc::Receiver<i64>>);
    impl Source for Thread {
        fn poll_next<'r>(&mut self, _: &Task<'r>, cx: &mut Context<'_>) -> Poll<Read<'r>>
        where
            Self: 'r,
        {
            if let Some(from) = &self.0 {
                let n = from.recv().expect("the thread sends one");
                self.0 = None;
                return Poll::Ready(Ok(Some(number(n))));
            }
            let (to, from) = std::sync::mpsc::channel();
            self.0 = Some(from);
            let waker = cx.waker().clone();
            let thread = std::thread::spawn(move || {
                to.send(7).unwrap();
                waker.wake();
            });
            // The executor of the tests does not wait for other threads.
            thread.join().unwrap();
            Poll::Pending
        }
    }
    let w = World::new();
    w.done(async |task| {
        let mut reader = Reader::open(w.source(task, Thread(None)));
        assert_eq!(seen(&reader.read(task).await), "7");
        Ok(())
    });
}

// ── A producer ─────────────────────────────────────────────────────────────

/// A panic is a fault that the reader is told of, or one line in the log:
/// before the future is there, before an item, and after one.
#[test]
fn a_producer_that_panics_has_failed() {
    let w = World::new();
    let at_once = || rust_does(|_, _| panic!("a producer that panics at once"));
    let later = |items: i64| {
        rust_does(move |task, out| {
            Box::pin(async move {
                for n in 0..items {
                    out.send(&task, number(n)).await?;
                }
                panic!("a producer that panics")
            })
        })
    };
    w.done(async |task| {
        let make = |does| {
            let ty = &task.descs()[w.ids.ints];
            task.with_cx(|cx| from_producer(cx, ty, does)).unwrap()
        };
        assert_eq!(read_all(task, make(at_once())).await, ["internal"]);
        assert_eq!(read_all(task, make(later(0))).await, ["internal"]);
        assert_eq!(read_all(task, make(later(2))).await, ["0", "1", "internal"]);
        assert!(w.lines.take().is_empty());
        let mut reader = Reader::open(make(later(1)));
        assert_eq!(seen(&reader.read(task).await), "0");
        drop(reader);
        Ok(())
    });
    let lines = w.lines.take();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("logged fault internal"), "{lines:?}");
}

fn rust_does(f: impl for<'r> FnOnce(Task<'r>, Sender<'r>) -> HeldFuture<'r, ()> + 'static) -> Does {
    Does::new(f)
}

/// An item of another type is a fault of the `send`, which consumes the item,
/// and the producer can go on.
#[test]
fn an_item_has_the_type_of_its_stream() {
    let w = World::new();
    let v = w.clone();
    w.done(async |task| {
        let s = rust_stream(&w, task, move |task, out| {
            Box::pin(async move {
                for odd in [text(&task, "no number"), Value::Null, Value::Void] {
                    let failure = out.send(&task, odd).await.unwrap_err();
                    v.say(shown(&failure));
                }
                out.send(&task, number(1)).await
            })
        });
        assert_eq!(read_all(task, s).await, ["1", "end"]);
        Ok(())
    });
    assert_eq!(w.lines.take(), ["internal", "internal", "internal"]);

    // Where the items are objects, one of another type is as odd.
    struct Odd<'t>(Owned<'t>);
    impl Source for Odd<'_> {
        fn poll_next<'r>(&mut self, _: &Task<'r>, _: &mut Context<'_>) -> Poll<Read<'r>>
        where
            Self: 'r,
        {
            let object: Owned<'r> = self.0.clone();
            Poll::Ready(Ok(Some(Value::Obj(object))))
        }
    }
    w.done(async |task| {
        let ty = &task.descs()[w.ids.texts];
        let odd = Odd(w.source(task, Counts(1)));
        let s = task.with_cx(|cx| from_source(cx, ty, odd)).unwrap();
        assert_eq!(read_all(task, s).await, ["internal"]);

        let block = w.code(move |task, given| {
            Box::pin(async move { send(&task, &sink_of(&given), number(1)).await })
        });
        let s = w.texts(task, block);
        assert_eq!(read_all(task, s).await, ["internal"]);
        let v = w.clone();
        let does = Does::new(move |task, out| {
            Box::pin(async move {
                let odd = v.source(&task, Counts(1));
                out.send(&task, Value::Obj(odd)).await
            })
        });
        let s = task.with_cx(|cx| from_producer(cx, ty, does)).unwrap();
        assert_eq!(read_all(task, s).await, ["internal"]);
        Ok(())
    });
}

/// Sender and producer are of use in a body of Rust as the natives are in a
/// block: one that stops, one that is cancelled, one that is never read.
#[test]
fn a_producer_in_rust_is_stopped_with_its_reader() {
    let w = World::new();
    w.done(async |task| {
        let make = || {
            let told = Told(w.lines.clone(), "the producer");
            let v = w.clone();
            rust_stream(&w, task, move |task, out| {
                let told = told;
                Box::pin(async move {
                    let _told = told;
                    for n in 1.. {
                        if let Err(failure) = out.send(&task, number(n)).await {
                            v.say(format!("{n}: {}", shown(&failure)));
                            return Err(failure);
                        }
                    }
                    Ok(())
                })
            })
        };
        drop(make());
        assert_eq!(w.lines.take(), ["the producer is dropped"]);
        let mut reader = Reader::open(make());
        assert_eq!(seen(&reader.read(task).await), "1");
        nap(task, 5).await?;
        drop(reader);
        settle(task).await;
        assert_eq!(w.lines.take(), ["2: Cancel", "the producer is dropped"]);
        Ok(())
    });
}

/// A producer can end with a signal that it was only told of, say by another
/// stream, and that never reached its turn. What it has started is stopped then
/// as well, the reader is told, and nothing is logged.
#[test]
fn a_producer_that_ends_with_a_signal_stops_what_it_started() {
    let w = World::new();
    let lines = w.lines.clone();
    let sim = w.sim();
    let end = w.turn(&sim, async |task| {
        let s = rust_stream(&w, task, move |task, _| {
            Box::pin(async move {
                let _runs_on = task.continuation().start(|other| async move {
                    let slept = nap(&other, 1_000).await;
                    lines.say(format!("the other: {}", seen(&slept.map(|()| None))));
                    Ok(())
                });
                task.sleep(ms(5)).await;
                Err(Failure::Signal(SignalKind::Cancel))
            })
        });
        assert_eq!(read_all(task, s).await, ["Cancel"]);
        Ok(())
    });
    assert_eq!(end, TurnEnd::Value(()));
    assert_eq!(w.lines.take(), ["the other: Cancel"]);
    assert!(sim.elapsed() < ms(20));
}

// ── The hook ───────────────────────────────────────────────────────────────

/// A service of the reader that no producer may have.
#[derive(Debug)]
struct Secret(Cell<bool>);

struct Hook {
    lines: Lines,
}

impl ProducerTurns for Hook {
    fn prepare<'r>(
        &self,
        task: &Task<'r>,
        turn: ContinuationBuilder<'r>,
    ) -> ContinuationBuilder<'r> {
        assert_eq!(
            task.with_cx(|cx| cx.service::<Secret>().map(|s| s.0.get())),
            Some(true)
        );
        self.lines.say("prepare");
        turn.service(Secret(Cell::new(false)))
    }

    fn finish<'r>(&self, task: Task<'r>) -> HeldFuture<'r, ()> {
        let lines = self.lines.clone();
        Box::pin(async move {
            nap(&task, 5).await?;
            lines.say("finish");
            Ok(())
        })
    }
}

/// Each turn of a producer goes through it, before it starts and once it has
/// succeeded; the reader is told of the end first (*interim*).
#[test]
fn the_hook_has_its_say_in_every_turn() {
    let w = World::new();
    let v = w.clone();
    let block = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            let secret = task.with_cx(|cx| cx.service::<Secret>().unwrap().0.get());
            v.say(format!("has the secret: {secret}"));
            send(&task, &sink_of(&given), number(1)).await
        })
    });
    let fails = w.sends("p", 1..);
    let hook = Rc::new(Hook {
        lines: w.lines.clone(),
    });
    let sim = w
        .builder()
        .runtime(|r| r.service(Producers(hook)).service(Secret(Cell::new(true))))
        .build();
    let end = w.turn(&sim, async |task| {
        let mut reader = Reader::open(w.stream(task, block));
        assert_eq!(seen(&reader.read(task).await), "1");
        assert_eq!(seen(&reader.read(task).await), "end");
        assert_eq!(w.lines.take(), ["prepare", "has the secret: false"]);
        // It is not stopped any more, now that the reader goes.
        drop(reader);
        settle(task).await;
        assert_eq!(w.lines.take(), ["finish"]);
        // One that is stopped has nothing to finish.
        let mut reader = Reader::open(w.stream(task, fails));
        assert_eq!(seen(&reader.read(task).await), "1");
        drop(reader);
        settle(task).await;
        assert_eq!(
            w.lines.take(),
            ["prepare", "p: 1 is sent", "p: 2 fails, Cancel"]
        );
        // Nor has one that fails.
        let s = rust_stream(&w, task, |_, _| {
            let fault = Fault::new(FaultKind::Encoding, "it is broken");
            Box::pin(ready(Err(Failure::Fault(fault))))
        });
        assert_eq!(read_all(task, s).await, ["encoding"]);
        settle(task).await;
        assert_eq!(w.lines.take(), ["prepare"]);
        Ok(())
    });
    assert_eq!(end, TurnEnd::Value(()));
}

/// Those of `map` and `filter` as well. Each is prepared by the task that reads
/// it, with the services that this one has.
#[test]
fn the_hook_sees_the_turns_of_map_and_filter() {
    struct Names(Lines);
    impl ProducerTurns for Names {
        fn prepare<'r>(
            &self,
            task: &Task<'r>,
            turn: ContinuationBuilder<'r>,
        ) -> ContinuationBuilder<'r> {
            self.0.say(format!("read by {:?}", task.kind()));
            turn
        }

        fn finish<'r>(&self, _: Task<'r>) -> HeldFuture<'r, ()> {
            self.0.say("finish");
            Box::pin(ready(Ok(())))
        }
    }
    let w = World::new();
    let block = w.code(|task, given| {
        Box::pin(async move { send(&task, &sink_of(&given), number(1)).await })
    });
    let (same, all) = (w.each(|n| n), w.test(|_| true));
    let hook = Producers(Rc::new(Names(w.lines.clone())));
    let sim = w.builder().runtime(|r| r.service(hook)).build();
    let end = w.turn(&sim, async |task| {
        let s = w.map(task, &w.stream(task, block), same)?;
        let s = w.filter(task, &s, all)?;
        assert_eq!(read_all(task, s).await, ["1", "end"]);
        Ok(())
    });
    assert_eq!(end, TurnEnd::Value(()));
    let lines = w.lines.take();
    let expected = [
        "read by Test",
        "read by Continuation",
        "read by Continuation",
        "finish",
        "finish",
        "finish",
    ];
    assert_eq!(lines, expected);
}

/// A message that says so when it runs, and fails if it is told to.
struct Says(Lines, &'static str, How);

#[derive(Clone, Copy)]
enum How {
    Done,
    Fails,
    Waits,
    Panics,
    PanicsLate,
}

impl Message for Says {
    fn run<'r>(self: Box<Self>, cx: &mut NativeCx<'_, 'r>) -> HeldStep<'r, ()> {
        self.0.say(self.1);
        match self.2 {
            How::Done => HeldStep::Done(()),
            How::Fails => {
                let fault = Fault::new(FaultKind::Encoding, "it is broken");
                HeldStep::Failed(Failure::Fault(fault))
            }
            How::Waits => {
                let nap = cx.task().unwrap().sleep(ms(5));
                HeldStep::Waiting(Box::pin(async move {
                    nap.await;
                    Ok(())
                }))
            }
            How::Panics => panic!("a message that panics"),
            How::PanicsLate => {
                let nap = cx.task().unwrap().sleep(ms(5));
                HeldStep::Waiting(Box::pin(async move {
                    nap.await;
                    panic!("a message that panics later")
                }))
            }
        }
    }
}

/// Effects that keep messages for the end, as those of a transaction do.
#[derive(Default)]
struct Keeps<'r>(VecDeque<Box<dyn Message>>, PlainEffects<'r>);

impl<'r> HeldEffects<'r> for Keeps<'r> {
    fn mark(&mut self) -> HeldStep<'r, Mark> {
        self.1.mark()
    }

    fn release(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        self.1.release(mark)
    }

    fn roll_back(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        self.1.roll_back(mark)
    }

    fn record(&mut self, effect: Effect<'r>) -> Result<Recorded<'r>, Fault> {
        match effect {
            Effect::AtCommit(message) => {
                self.0.push_back(message);
                Ok(Recorded::Kept)
            }
            other => self.1.record(other),
        }
    }

    fn commit_to_come(&self) -> bool {
        false
    }

    fn next_after_commit(&mut self) -> Option<Due<'r>> {
        let message = self.0.pop_front().map(Due::Message);
        message.or_else(|| self.1.next_after_commit())
    }

    fn next_after_response(&mut self) -> Option<Owned<'r>> {
        self.1.next_after_response()
    }

    fn take_collected(&mut self, ty: TypeId) -> Vec<Box<dyn Any>> {
        self.1.take_collected(ty)
    }
}

/// Gives each producer such effects, and leaves the rest as it is provided.
struct Gives;

impl ProducerTurns for Gives {
    fn prepare<'r>(&self, _: &Task<'r>, turn: ContinuationBuilder<'r>) -> ContinuationBuilder<'r> {
        turn.effects(Box::new(Keeps::default()))
    }
}

/// As provided, what the producer has recorded for after the commit runs when
/// it has succeeded: in order, and past what fails. A block for after the
/// response never does, and is logged (*interim*).
#[test]
fn what_a_producer_has_recorded_runs_after_it() {
    let w = World::new();
    let v = w.clone();
    let after = w.code(move |_, _| {
        let v = v.clone();
        Box::pin(async move {
            v.say("the block");
            Ok(())
        })
    });
    let never = w.code(|_, _| unreachable!("there is no response"));
    let v = w.clone();
    let late = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            // Its producer has ended, and so has the sink.
            v.say("late");
            send(&task, &given.captured(0), number(9)).await
        })
    });
    let block = |ends: &'static str, messages: bool| {
        let v = w.clone();
        w.code(move |task, given| {
            let v = v.clone();
            Box::pin(async move {
                let out = sink_of(&given);
                let record = |effect| {
                    let recorded = task.with_cx(|cx| cx.record_effect(effect));
                    assert!(matches!(recorded, Ok(Recorded::Kept)));
                };
                let unit = |f| v.closure(&task, v.ids.unit, f, vec![]);
                let late = v.closure(&task, v.ids.unit_with_sink, late, vec![out.clone()]);
                record(Effect::AfterCommit(late));
                record(Effect::AfterCommit(unit(after)));
                record(Effect::AfterResponse(unit(never)));
                if messages {
                    for (name, how) in [
                        ("one", How::Fails),
                        ("two", How::Waits),
                        ("three", How::Panics),
                        ("four", How::PanicsLate),
                        ("five", How::Done),
                    ] {
                        let says = Says(v.lines.clone(), name, how);
                        record(Effect::AtCommit(Box::new(says)));
                    }
                }
                send(&task, &out, number(1)).await?;
                send(&task, &out, number(2)).await?;
                if ends == "Bad" {
                    Err(v.bad(&task))
                } else {
                    Ok(())
                }
            })
        })
    };
    let run = |ends: &'static str, messages: bool| {
        let block = block(ends, messages);
        let hook = messages.then(|| Producers(Rc::new(Gives)));
        let sim = match hook {
            Some(hook) => w.builder().runtime(|r| r.service(hook)).build(),
            None => w.sim(),
        };
        let end = w.turn(&sim, async |task| {
            let mut reader = Reader::open(w.stream(task, block));
            assert_eq!(seen(&reader.read(task).await), "1");
            if ends != "early" {
                assert_eq!(seen(&reader.read(task).await), "2");
                assert_eq!(seen(&reader.read(task).await), ends);
            }
            Ok(())
        });
        assert_eq!(end, TurnEnd::Value(()));
        let lines = w.lines.take();
        let kinds = lines
            .iter()
            .map(|l| l.split(": ").next().unwrap().to_owned());
        kinds.collect::<Vec<_>>()
    };
    let internal = "logged fault internal";
    let blocks = ["late", internal, "the block", internal];
    assert_eq!(run("end", false), blocks);
    let messages = [
        "one",
        "logged fault encoding",
        "two",
        "three",
        internal,
        "four",
        internal,
        "five",
    ];
    assert_eq!(run("end", true), [&messages[..], &blocks].concat());
    // What one that fails or is stopped has recorded is dropped.
    for messages in [false, true] {
        assert!(run("Bad", messages).is_empty());
        assert!(run("early", messages).is_empty());
    }
}

/// A hook with work of its own can have the provided one done in the middle of
/// it, and keep the blocks for after the response, which that would only log.
#[test]
fn a_hook_can_do_what_is_provided() {
    struct Around(Lines);
    impl ProducerTurns for Around {
        fn finish<'r>(&self, task: Task<'r>) -> HeldFuture<'r, ()> {
            let lines = self.0.clone();
            Box::pin(async move {
                let next = || task.with_cx(|cx| cx.next_after_response());
                let kept: Vec<_> = std::iter::from_fn(next).collect();
                lines.say(format!("before, with {}", kept.len()));
                run_after_commit(task.clone()).await?;
                lines.say("behind");
                Ok(())
            })
        }
    }
    let w = World::new();
    let says = |line: &'static str, time| {
        let v = w.clone();
        w.code(move |task, _| {
            let v = v.clone();
            Box::pin(async move {
                nap(&task, time).await?;
                v.say(line);
                Ok(())
            })
        })
    };
    let (slow, quick) = (says("slow", 10), says("quick", 0));
    let v = w.clone();
    let block = w.code(move |task, given| {
        let v = v.clone();
        Box::pin(async move {
            for (f, after_response) in [(slow, false), (quick, true), (quick, false)] {
                let f = v.closure(&task, v.ids.unit, f, vec![]);
                let effect = match after_response {
                    true => Effect::AfterResponse(f),
                    false => Effect::AfterCommit(f),
                };
                let recorded = task.with_cx(|cx| cx.record_effect(effect));
                assert!(matches!(recorded, Ok(Recorded::Kept)));
            }
            send(&task, &sink_of(&given), number(1)).await
        })
    });
    for stops in [false, true] {
        let hook = Producers(Rc::new(Around(w.lines.clone())));
        let sim = w.builder().runtime(|r| r.service(hook)).build();
        let turn = sim.runtime().turn(TurnKind::Test);
        let turn = turn.run([], async |task: Task<'_>, []| {
            let all = read_all(&task, w.stream(&task, block)).await;
            assert_eq!(all, ["1", "end"]);
            // While the first block sleeps.
            task.sleep(ms(5)).await;
            if stops {
                task.signals().raise(SignalKind::Cancel);
            }
            Ok(())
        });
        let _ = sim.block_on(turn);
        nothing_is_left(&sim);
        let expected: &[&str] = match stops {
            false => &["before, with 1", "slow", "quick", "behind"],
            // The rest is dropped, and a signal is no failure to log.
            true => &["before, with 1"],
        };
        assert_eq!(w.lines.take(), expected);
    }
}

/// A hook that panics is a fault of the read, or a line in the log.
#[test]
fn a_hook_that_panics_leaves_no_reader_waiting() {
    struct Broken(bool);
    impl ProducerTurns for Broken {
        fn prepare<'r>(
            &self,
            _: &Task<'r>,
            turn: ContinuationBuilder<'r>,
        ) -> ContinuationBuilder<'r> {
            assert!(!self.0, "a hook that panics before");
            turn
        }

        fn finish<'r>(&self, _: Task<'r>) -> HeldFuture<'r, ()> {
            panic!("a hook that panics after")
        }
    }
    let w = World::new();
    let block = w.sends("p", [1]);
    for (before, expected) in [(true, &["internal", "end"][..]), (false, &["1", "end"])] {
        let hook = Producers(Rc::new(Broken(before)));
        let sim = w.builder().runtime(|r| r.service(hook)).build();
        let end = w.turn(&sim, async |task| {
            let mut reader = Reader::open(w.stream(task, block));
            let mut read = async || {
                // Without the wait of a task, which would catch a panic too.
                seen(&poll_fn(|cx| reader.poll_next(task, cx)).await)
            };
            Ok(vec![read().await, read().await])
        });
        assert_eq!(
            end,
            TurnEnd::Value(expected.iter().map(|s| (*s).to_owned()).collect())
        );
        let logged = w.lines.take();
        let logged: Vec<_> = logged.iter().filter(|l| l.starts_with("logged")).collect();
        assert_eq!(logged.len(), usize::from(!before), "{logged:?}");
    }
}

// ── The natives ────────────────────────────────────────────────────────────

const T: TypeArg = TypeArg::new(0);

/// What the two files of signatures say about each native, by hand.
const DECLARED: [(&str, &[ParamForm], ResultForm); 7] = {
    const REF: ParamForm = ParamForm::Ordinary(FormType::Slot(Slot::REF));
    const INT: ParamForm = ParamForm::Ordinary(FormType::Slot(Slot::scalar(ScalarKind::Int)));
    const STREAM: ResultForm = ResultForm::Value(FormType::Slot(Slot::REF));
    [
        (
            "std_stream_stream",
            &[ParamForm::TypeArg, ParamForm::Block],
            STREAM,
        ),
        ("std_streams_collect", &[REF], STREAM),
        ("std_streams_filter", &[REF, ParamForm::Block], STREAM),
        ("std_streams_map", &[REF, ParamForm::Block], STREAM),
        ("std_streams_merge", &[REF, REF], STREAM),
        (
            "std_streams_send",
            &[REF, ParamForm::Ordinary(FormType::Arg(T))],
            ResultForm::Void,
        ),
        ("std_streams_take", &[REF, INT], STREAM),
    ]
};

#[test]
fn each_native_fits_its_signature() {
    assert_eq!(FUNCTIONS.len(), DECLARED.len());
    for (f, (symbol, forms, result)) in FUNCTIONS.iter().zip(DECLARED) {
        assert_eq!(f.symbol(), symbol);
        assert_eq!(check_forms(forms, result, f.sig()), Ok(()), "{symbol}");
    }
    let mut symbols: Vec<_> = FUNCTIONS.iter().map(|f| f.symbol()).collect();
    symbols.extend(TYPES.iter().map(|t| t.symbol()));
    symbols.sort_unstable();
    let written = [
        include_str!("../../../std/sig/core/stream.sig"),
        include_str!("../../../std/sig/app/streams.sig"),
    ];
    let mut expected: Vec<_> = written
        .iter()
        .flat_map(|s| s.lines())
        .filter_map(|l| l.trim().strip_prefix("native "))
        .collect();
    expected.sort_unstable();
    assert_eq!(symbols, expected);
}

/// Where no task runs, each has a fault.
#[test]
fn no_native_works_without_a_task() {
    let w = World::new();
    w.done(async |task| {
        let s = w.stream(task, 0);
        let f = w.closure(task, w.ids.each, 0, vec![]);
        let n = number(1);
        let host = &mut TestHost::over(task.region(), task.descs());
        let mut cx = NativeCx::new(host);
        let int = [Ret::Value(TyRef::of(DescId::INT)); 2];
        let types = |ty| CallTypes::new(&int).with_result(ty);
        let (one, two) = (
            [CallArg::owned(&s)],
            [CallArg::owned(&s), CallArg::owned(&f)],
        );
        let ints = w.ids.ints;
        let called = [
            cx.call_native_with::<natives::Make>(&[CallArg::owned(&f)], types(ints)),
            cx.call_native_with::<natives::Map>(&two, types(ints)),
            cx.call_native_with::<natives::Filter>(&two, types(ints)),
            cx.call_native_with::<natives::Merge>(&two, types(ints)),
            cx.call_native_with::<natives::Take>(
                &[CallArg::owned(&s), CallArg::value(&n)],
                types(ints),
            ),
            cx.call_native_with::<natives::Collect>(&one, types(w.ids.list)),
            cx.call_native_with::<natives::SendItem>(
                &[CallArg::owned(&s), CallArg::value(&n)],
                CallTypes::new(&int),
            ),
        ];
        for (called, (symbol, ..)) in called.into_iter().zip(DECLARED) {
            match called.unwrap() {
                Called::Failed(failure) => {
                    assert_eq!(kind_of(&failure), FaultKind::Internal, "{symbol}");
                }
                other => panic!("{symbol}: {other:?}"),
            }
        }
        // None has taken the stream.
        assert!(is_stream(s.val()));
        assert_eq!(held(task).1, 1);
        Ok(())
    });
}
