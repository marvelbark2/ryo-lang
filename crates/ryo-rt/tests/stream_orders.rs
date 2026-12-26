//! Whatever ends a stream, at whichever step: the reader goes, its turn or the
//! producer is stopped, or the turn is dropped. Each is tried before every step
//! of small schedules, in every order of the steps, and one behind the other.
//! After each nobody waits any more, no count and no handle is left, every item
//! was read once or not at all, and every failure was told once.

mod stream_support;
mod task_support;

use std::cell::{Cell, RefCell};
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::rc::Rc;
use std::task::{Poll, Waker};

use ryo_rt::abi::{CallArg, Failure, Item, Owned, SignalKind, Status, Value};
use ryo_rt::coll::list_get;
use ryo_rt::layout::Scalar;
use ryo_rt::signal::Signals;
use ryo_rt::stream::{Reader, natives};
use ryo_rt::task::testing::Orders;
use ryo_rt::task::{Task, TurnEnd, TurnKind};
use stream_support::*;
use task_support::{ms, nothing_is_left};

// ── What happens ───────────────────────────────────────────────────────────

/// What happens before a step.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Event {
    /// The reader stops, whatever it is waiting for.
    ReaderGoes,
    /// The turn of the reader has a signal.
    TurnStops(SignalKind),
    /// The producer is cancelled by somebody else.
    ProducerStops,
    /// All of it is dropped.
    TurnIsDropped,
}

const EVENTS: [Event; 5] = [
    Event::ReaderGoes,
    Event::TurnStops(SignalKind::Cancel),
    Event::TurnStops(SignalKind::Deadline),
    Event::ProducerStops,
    Event::TurnIsDropped,
];

/// What a run and the events in it share.
#[derive(Clone, Default)]
struct Scene {
    /// The reader is to go, and what wakes it.
    goes: Rc<Cell<bool>>,
    waker: Rc<RefCell<Option<Waker>>>,
    /// The signals of the first producer that has started.
    producer: Rc<RefCell<Option<Signals>>>,
}

impl Scene {
    fn begin(&self) {
        self.goes.set(false);
        self.waker.take();
        self.producer.take();
    }

    /// Called by each producer when it starts.
    fn started(&self, task: &Task<'_>) {
        self.producer.borrow_mut().get_or_insert(task.signals());
    }

    /// Runs `reads` until it ends or the reader has to go.
    async fn until_it_goes<T>(&self, reads: impl Future<Output = T>) -> Option<T> {
        let mut reads = pin!(reads);
        poll_fn(|cx| {
            if self.goes.get() {
                return Poll::Ready(None);
            }
            self.waker.replace(Some(cx.waker().clone()));
            reads.as_mut().poll(cx).map(Some)
        })
        .await
    }

    /// Lets `event` happen to the turn with these signals, unless that is to be
    /// dropped: then it says so.
    fn happens(&self, event: Event, turn: &Signals) -> bool {
        match event {
            Event::ReaderGoes => {
                self.goes.set(true);
                if let Some(waker) = self.waker.take() {
                    waker.wake();
                }
            }
            Event::TurnStops(kind) => turn.raise(kind),
            Event::ProducerStops => {
                if let Some(signals) = &*self.producer.borrow() {
                    signals.raise(SignalKind::Cancel);
                }
            }
            Event::TurnIsDropped => return true,
        }
        false
    }
}

// ── One run ────────────────────────────────────────────────────────────────

struct Run {
    dropped: bool,
    /// How many of the events have happened.
    happened: usize,
    lines: Vec<String>,
}

/// One run of `reads`, with `events` before the steps that they come with.
fn run(
    w: &World,
    scene: &Scene,
    orders: &Orders,
    events: &[(Event, usize)],
    reads: impl for<'r> AsyncFn(&Task<'r>) -> Result<(), Failure<'r>>,
) -> Run {
    scene.begin();
    let sim = w.builder().runtime(|r| r.grace(ms(50)));
    let sim = sim.orders(orders).build();
    let turn = sim.runtime().turn(TurnKind::Test);
    let turn = turn.run([], async |task: Task<'_>, []| {
        let before = held(&task);
        let ended = scene.until_it_goes(reads(&task)).await;
        settle(&task).await;
        assert_eq!(held(&task), before, "a count is leaked");
        // Its kind is enough, and an error would be one that is alive.
        match ended {
            Some(Err(Failure::Signal(kind))) => Err(Failure::Signal(kind)),
            Some(Err(other)) => panic!("{other:?}"),
            Some(Ok(())) | None => Ok(()),
        }
    });
    let (mut steps, mut happened) = (0, 0);
    let mut turn = Box::pin(turn);
    // With the orders given, one poll is one step.
    let end = sim.block_on(poll_fn(|cx| {
        while let Some(&(event, _)) = events.get(happened).filter(|e| e.1 == steps) {
            happened += 1;
            if scene.happens(event, turn.signals()) {
                return Poll::Ready(None);
            }
        }
        steps += 1;
        turn.as_mut().poll(cx).map(Some)
    }));
    drop(turn);
    scene.begin();
    nothing_is_left(&sim);
    assert!(!matches!(end, Some(TurnEnd::Abandoned)));
    Run {
        dropped: end.is_none(),
        happened,
        lines: w.lines.take(),
    }
}

/// The numbers of the items of `name` that were read.
fn read_of(lines: &[String], name: &str) -> Vec<u32> {
    let read = lines.iter().filter_map(|l| l.strip_prefix("read "));
    read.filter_map(|item| item.strip_prefix(name)?.parse().ok())
        .collect()
}

fn count(lines: &[String], line: &str) -> usize {
    lines.iter().filter(|l| *l == line).count()
}

/// [`run`], and what holds of each. Says whether every event came to happen.
fn checked(
    w: &World,
    scene: &Scene,
    orders: &Orders,
    events: &[(Event, usize)],
    reads: impl for<'r> AsyncFn(&Task<'r>) -> Result<(), Failure<'r>>,
) -> bool {
    let run = run(w, scene, orders, events, reads);
    let lines = &run.lines;
    let what = format!("{events:?}: {lines:?}");
    let had = |event| events[..run.happened].iter().any(|e| e.0 == event);
    assert_eq!(run.dropped, had(Event::TurnIsDropped), "{what}");
    for name in ["a", "b"] {
        // None twice, and none left out but by a producer that somebody else
        // stops: that takes back the one with which it waits.
        let read = read_of(lines, name);
        assert!(read.is_sorted_by(|a, b| a < b), "{what}");
        let first = read.last().is_none_or(|&last| last as usize == read.len());
        assert!(first || had(Event::ProducerStops), "{what}");
    }
    let failed = count(lines, "fails: Bad");
    let logged = count(lines, "logged error Bad");
    assert_eq!(count(lines, "read Bad") + logged, failed, "{what}");
    let logs = lines.iter().filter(|l| l.starts_with("logged "));
    assert_eq!(logs.count(), logged, "{what}");
    run.happened == events.len()
}

/// The steps before which something happens: all, or a few under Miri.
fn steps() -> impl Iterator<Item = usize> {
    let (step, most) = if cfg!(miri) { (3, 6) } else { (1, usize::MAX) };
    (0..=most).step_by(step)
}

/// Every event before every step of `reads`, in every order; and, if there are
/// to be `two`, each other one at the same step or a later one.
fn everywhere(
    w: &World,
    scene: &Scene,
    two: bool,
    reads: impl for<'r> AsyncFn(&Task<'r>) -> Result<(), Failure<'r>>,
) {
    // Says whether there was such a step in any order.
    let try_all = |events: &[(Event, usize)]| {
        let mut reached = false;
        orders(5_000, |orders| {
            reached |= checked(w, scene, orders, events, &reads);
        });
        reached
    };
    for first in EVENTS {
        for at in steps() {
            if !try_all(&[(first, at)]) {
                break;
            }
            if !two || cfg!(miri) || first == Event::TurnIsDropped {
                continue;
            }
            for second in EVENTS.into_iter().filter(|e| *e != first) {
                for later in at.. {
                    if !try_all(&[(first, at), (second, later)]) {
                        break;
                    }
                }
            }
        }
    }
}

// ── The producers and the readers ──────────────────────────────────────────

/// How a producer of these tests ends.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ends {
    Well,
    Badly,
    /// It fails in its deferred code.
    Late,
}

/// A block that sends the items `name`1 to `name``items`. Then it has deferred
/// code, which waits and sends one more. It says what it fails with.
fn sends_and_defers(w: &World, scene: &Scene, name: &'static str, items: u32, ends: Ends) -> u32 {
    let (v, scene) = (w.clone(), scene.clone());
    w.code(move |task, given| {
        let (v, scene) = (v.clone(), scene.clone());
        Box::pin(async move {
            scene.started(&task);
            let out = sink_of(&given);
            let one = async |n| send(&task, &out, text(&task, &format!("{name}{n}"))).await;
            let body = async {
                for n in 1..=items {
                    one(n).await?;
                }
                match ends {
                    Ends::Badly => Err(v.bad(&task)),
                    _ => Ok(()),
                }
            };
            let mut result = body.await;
            let deferred = async {
                nap(&task, 1).await?;
                one(items + 1).await?;
                match ends {
                    Ends::Late => Err(v.bad(&task)),
                    _ => Ok(()),
                }
            };
            // A failure behind another is a line in the log, which is not for
            // the stream to write.
            if let (Err(failure), true) = (deferred.await, result.is_ok()) {
                result = Err(failure);
            }
            if let Err(failure) = &result {
                v.say(format!("fails: {}", shown(failure)));
            }
            result
        })
    })
}

/// Reads by `next` or by `read` until the stream has ended, and once more. A
/// signal may be the reader's own, and then it stops.
async fn read_on<'r>(
    w: &World,
    task: &Task<'r>,
    s: Owned<'r>,
    by_next: bool,
) -> Result<(), Failure<'r>> {
    let mut reader = Reader::open(s);
    loop {
        let read = match by_next {
            true => next(task, &mut reader).await,
            false => reader.read(task).await,
        };
        w.say(format!("read {}", seen(&read)));
        match read {
            Ok(Some(_)) => {}
            Err(Failure::Signal(kind)) => return Err(Failure::Signal(kind)),
            Ok(None) | Err(_) => {
                assert_eq!(seen(&reader.read(task).await), "end");
                return Ok(());
            }
        }
        task.sleep(ms(1)).await;
    }
}

/// [`everywhere`] for a producer that ends in each way. `reads` makes a stream of
/// its block and reads that.
fn whichever_way(
    items: u32,
    two: bool,
    reads: impl for<'r> AsyncFn(&World, &Scene, &Task<'r>, u32) -> Result<(), Failure<'r>>,
) {
    let mut ways = vec![Ends::Late];
    if !cfg!(miri) {
        ways.extend([Ends::Badly, Ends::Well]);
    }
    for ends in ways {
        let (w, scene) = (World::new(), Scene::default());
        let block = sends_and_defers(&w, &scene, "a", items, ends);
        everywhere(&w, &scene, two, async |task| {
            reads(&w, &scene, task, block).await
        });
    }
}

// ── One producer ───────────────────────────────────────────────────────────

#[test]
fn one_producer() {
    for by_next in [true, false] {
        whichever_way(2, true, async |w, _, task, block| {
            read_on(w, task, w.texts(task, block), by_next).await
        });
    }
}

#[test]
fn the_first_items_of_one() {
    for n in 1..=3 {
        whichever_way(2, true, async |w, _, task, block| {
            let (s, n) = (w.texts(task, block), number(n));
            let args = [CallArg::owned(&s), CallArg::value(&n)];
            let s = made(op::<natives::Take>(task, &args, w.ids.texts))?;
            read_on(w, task, s, true).await
        });
    }
}

/// A `map` has a turn too, and so has a `filter`.
#[test]
fn one_through_a_function() {
    for keeps in [false, true] {
        whichever_way(1, true, async |w, _, task, block| {
            let f = w.program().function(move |_, mut given, out| {
                out.put_value(match keeps {
                    false => given.args.remove(0),
                    true => Value::Scalar(Scalar::Bool(true)),
                })
                .unwrap();
                Status::Done
            });
            let ty = if keeps {
                w.ids.test_text
            } else {
                w.ids.each_text
            };
            let (s, f) = (w.texts(task, block), w.closure(task, ty, f, vec![]));
            let args = [CallArg::owned(&s), CallArg::owned(&f)];
            let s = match keeps {
                false => op::<natives::Map>(task, &args, w.ids.texts),
                true => op::<natives::Filter>(task, &args, w.ids.texts),
            };
            read_on(w, task, made(s)?, true).await
        });
    }
}

#[test]
fn all_of_one() {
    whichever_way(2, true, async |w, _, task, block| {
        let s = w.texts(task, block);
        let all = op::<natives::Collect>(task, &[CallArg::owned(&s)], w.ids.text_list);
        match finish(task, all).await {
            Ok(Value::Obj(list)) => {
                let items = (0..).map_while(|i| list_get(list.val(), i).ok());
                for item in items {
                    let Item::Obj(item) = item else {
                        panic!("{item:?}")
                    };
                    w.say(format!("read {}", item.str().unwrap()));
                }
            }
            Ok(other) => panic!("{other:?}"),
            Err(Failure::Signal(kind)) => return Err(Failure::Signal(kind)),
            Err(failure) => w.say(format!("read {}", shown(&failure))),
        }
        Ok(())
    });
}

/// Two tasks read the same stream, and one of them gets it.
#[test]
fn two_readers() {
    whichever_way(1, false, async |w, _, task, block| {
        let s = w.texts(task, block);
        let v = w.clone();
        let reads = w.code(move |task, given| {
            let v = v.clone();
            Box::pin(async move { read_on(&v, &task, given.captured(0), true).await })
        });
        let over = || w.closure(task, w.ids.unit_over_texts, reads, vec![s.clone()]);
        beside(task, &over(), &over()).await
    });
}

// ── More than one ──────────────────────────────────────────────────────────

#[test]
fn two_merged() {
    for other in [Ends::Well, Ends::Late] {
        whichever_way(1, false, async |w, scene, task, block| {
            let b = sends_and_defers(w, scene, "b", 0, other);
            let s = w.merge_texts(task, &w.texts(task, block), &w.texts(task, b));
            read_on(w, task, s, true).await
        });
    }
}

#[test]
fn one_merged_with_one_that_has_ended() {
    for ended_first in [true, false] {
        whichever_way(1, false, async |w, _, task, block| {
            let ended = w.code(|_, _| Box::pin(async { Ok(()) }));
            let mut both = [w.texts(task, ended), w.texts(task, block)];
            if !ended_first {
                both.reverse();
            }
            let s = w.merge_texts(task, &both[0], &both[1]);
            read_on(w, task, s, false).await
        });
    }
}

/// Two branches of the producer send, each its own items.
#[test]
fn branches_that_send() {
    let (w, scene) = (World::new(), Scene::default());
    let branch = |name: &'static str| {
        w.code(move |task, given| {
            Box::pin(async move {
                for n in 1..=2 {
                    let item = text(&task, &format!("{name}{n}"));
                    send(&task, &given.captured(0), item).await?;
                }
                Ok(())
            })
        })
    };
    let (a, b) = (branch("a"), branch("b"));
    let (v, s) = (w.clone(), scene.clone());
    let both = w.code(move |task, given| {
        let (v, s) = (v.clone(), s.clone());
        Box::pin(async move {
            s.started(&task);
            let over = |f| v.closure(&task, v.ids.unit_with_sink, f, vec![sink_of(&given)]);
            beside(&task, &over(a), &over(b)).await
        })
    });
    everywhere(&w, &scene, false, async |task| {
        read_on(&w, task, w.texts(task, both), true).await
    });
}

/// A turn inside the producer's sends, so its items are copied.
#[test]
fn a_turn_inside_sends() {
    let (w, scene) = (World::new(), Scene::default());
    let s = scene.clone();
    let block = w.code(move |task, given| {
        let s = s.clone();
        Box::pin(async move {
            s.started(&task);
            let inside = task.inner_turn(TurnKind::Test);
            let end = inside.run([sink_of(&given)], async |inner: Task<'_>, [out]| {
                for n in 1..=2 {
                    send(&inner, &out, text(&inner, &format!("a{n}"))).await?;
                }
                Ok(())
            });
            match end.await {
                TurnEnd::Value(()) => send(&task, &sink_of(&given), text(&task, "a3")).await,
                _ => Err(Failure::Signal(SignalKind::Cancel)),
            }
        })
    });
    everywhere(&w, &scene, true, async |task| {
        read_on(&w, task, w.texts(task, block), true).await
    });
}

/// The block of another producer has the sink. That one goes on when the stream
/// is closed, and its `send` fails.
#[test]
fn another_producer_sends() {
    let (w, scene) = (World::new(), Scene::default());
    let sends = w.code(move |task, given| {
        Box::pin(async move {
            for n in 1..=2 {
                let item = text(&task, &format!("a{n}"));
                if send(&task, &given.captured(0), item).await.is_err() {
                    break;
                }
            }
            send(&task, &sink_of(&given), text(&task, "its own")).await
        })
    });
    let (v, s) = (w.clone(), scene.clone());
    let lends = w.code(move |task, given| {
        let (v, s) = (v.clone(), s.clone());
        Box::pin(async move {
            s.started(&task);
            let f = v.closure(&task, v.ids.block_with_sink, sends, vec![sink_of(&given)]);
            let s = made(op::<natives::Make>(
                &task,
                &[CallArg::owned(&f)],
                v.ids.texts,
            ))?;
            let mut reader = Reader::open(s);
            while reader.read(&task).await?.is_some() {}
            Ok(())
        })
    });
    everywhere(&w, &scene, true, async |task| {
        read_on(&w, task, w.texts(task, lends), false).await
    });
}
