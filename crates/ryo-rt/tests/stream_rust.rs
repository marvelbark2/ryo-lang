//! Streams for whoever writes Rust: what a `Source` and a `Producer` can rely
//! on, what they owe, the hook of the producers' turns, and the records of the
//! natives.

mod stream_support;
mod task_support;

use std::any::{Any, TypeId};
use std::cell::Cell;
use std::collections::VecDeque;
use std::future::{Future, ready};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::LazyLock;
use std::task::{Context, Poll};

use ryo_rt::abi::testing::TestHost;
use ryo_rt::abi::{
    CallArg, CallTypes, Called, Due, Effect, Failure, Fault, FaultKind, FormType, HeldEffects,
    HeldFuture, HeldStep, Mark, Message, NativeCx, Owned, ParamForm, PlainEffects, Recorded,
    ResultForm, SignalKind, TypeArg, Value, check_forms,
};
use ryo_rt::desc::{DescId, DescTable, Ret, TyRef};
use ryo_rt::layout::{ScalarKind, Slot};
use ryo_rt::stream::{
    FUNCTIONS, Producer, ProducerTurns, Producers, Read, Reader, Sender, Source, TYPES,
    from_producer, from_source, natives,
};
use ryo_rt::task::{ContinuationBuilder, Nap, Task, TurnEnd};
use stream_support::*;
use task_support::ms;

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
        static OTHER: LazyLock<(DescTable, Ids)> = LazyLock::new(table);
        let (descs, ids) = &*OTHER;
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
                    let how = [How::Fails, How::Waits, How::Panics, How::Done];
                    for (name, how) in ["one", "two", "three", "four"].into_iter().zip(how) {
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
    ];
    assert_eq!(run("end", true), [&messages[..], &blocks].concat());
    // What one that fails or is stopped has recorded is dropped.
    for messages in [false, true] {
        assert!(run("Bad", messages).is_empty());
        assert!(run("early", messages).is_empty());
    }
}

/// A hook that panics is a fault of the read, or a line in the log.
#[test]
fn a_hook_that_panics_leaves_no_reader_waiting() {
    struct Breaks(bool);
    impl ProducerTurns for Breaks {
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
    for (before, expected) in [(true, &["internal"][..]), (false, &["1", "end"])] {
        let hook = Producers(Rc::new(Breaks(before)));
        let sim = w.builder().runtime(|r| r.service(hook)).build();
        let end = w.turn(&sim, async |task| {
            Ok(read_all(task, w.stream(task, block)).await)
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
