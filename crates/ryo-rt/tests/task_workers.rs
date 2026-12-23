//! The threads that turns run on, and how deep calls nest there.

mod task_support;

use std::cell::Cell;
use std::num::NonZeroUsize;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::task::{Context, Waker};
use std::time::Duration;

use ryo_rt::abi::{Completion, FaultKind, ResultShape, Results, SignalKind, Status, Value};
use ryo_rt::task::{
    Runtime, Task, TurnEnd, TurnFailure, TurnKind, Workers, parallel, start_workers,
};
use ryo_rt::time::{SystemClock, TestClock};
use task_support::*;

fn count(n: usize) -> Option<NonZeroUsize> {
    Some(NonZeroUsize::new(n).unwrap())
}

/// Each worker makes a future that is not `Send`, with a turn in it.
#[test]
#[cfg_attr(miri, ignore = "a tokio runtime on threads")]
fn each_worker_runs_its_own_future() {
    let ran = Arc::new(AtomicUsize::new(0));
    let sum = ran.clone();
    let workers = start_workers(count(3), move |worker| {
        assert_eq!(worker.count(), 3);
        let name = std::thread::current().name().map(str::to_owned);
        assert_eq!(name, Some(format!("ryo-worker-{}", worker.index())));
        let sum = sum.clone();
        async move {
            let s = Script::new();
            let f = s.add([Pause, Sleep(2), Loop(20_000), Return(1)]);
            let runtime = Runtime::builder(s.descs().clone(), s.clone()).build();
            let turn = runtime.turn(TurnKind::Request).run([], {
                let s = s.clone();
                async move |task: Task<'_>, []| s.call_in(&task, f).await
            });
            assert_eq!(turn.await, TurnEnd::Value(1));
            assert_eq!(runtime.live_tasks(), 0);
            sum.fetch_add(1 << (4 * worker.index()), Ordering::SeqCst);
        }
    })
    .unwrap();
    workers.join().unwrap();
    assert_eq!(ran.load(Ordering::SeqCst), 0x111);
}

#[test]
#[cfg_attr(miri, ignore = "a tokio runtime on threads")]
fn there_is_one_worker_for_each_core() {
    let ran = Arc::new(AtomicUsize::new(0));
    let sum = ran.clone();
    let workers: Workers = start_workers(None, move |_| {
        sum.fetch_add(1, Ordering::SeqCst);
        async {}
    })
    .unwrap();
    let count = workers.handle().count();
    workers.join().unwrap();
    assert_eq!(count, std::thread::available_parallelism().unwrap().get());
    assert_eq!(ran.load(Ordering::SeqCst), count);
}

/// A job is made on the worker that it is handed to, so it need not be `Send`.
#[test]
#[cfg_attr(miri, ignore = "a tokio runtime on threads")]
fn a_job_goes_to_the_worker_that_is_chosen() {
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let workers = start_workers(count(2), move |_| {
        let mut stopped = stopped.clone();
        async move {
            stopped.wait_for(|&s| s).await.unwrap();
        }
    })
    .unwrap();
    let (tell, told) = std::sync::mpsc::channel();
    let handle = workers.handle().clone();
    for to in [1, 0, 1] {
        let tell = tell.clone();
        let given = handle.give(to, move || {
            let local = Rc::new(to);
            async move {
                tokio::task::yield_now().await;
                let name = std::thread::current().name().unwrap().to_owned();
                tell.send((*local, name)).unwrap();
            }
        });
        assert!(given);
    }
    let mut seen: Vec<_> = (0..3).map(|_| told.recv().unwrap()).collect();
    seen.sort();
    let expected = [
        (0, "ryo-worker-0"),
        (1, "ryo-worker-1"),
        (1, "ryo-worker-1"),
    ]
    .map(|(to, name)| (to, name.to_owned()));
    assert_eq!(seen, expected);
    stop.send(true).unwrap();
    workers.join().unwrap();
    assert!(!handle.give(0, || async {}), "nobody is there");
}

#[test]
#[cfg_attr(miri, ignore = "a tokio runtime on threads")]
fn a_panic_is_reported_when_the_workers_are_joined() {
    let workers = start_workers(count(3), |worker| async move {
        tokio::task::yield_now().await;
        if worker.index() > 0 {
            panic!("worker {} has a bug", worker.index());
        }
    });
    let panicked = workers.unwrap().join().unwrap_err();
    assert_eq!(panicked.worker, 1);
    assert_eq!(panicked.message, "worker 1 has a bug");
    assert_eq!(
        panicked.to_string(),
        "worker 1 panicked: worker 1 has a bug"
    );

    // One in a job, or in what makes it, ends that job and not the worker.
    let done = Arc::new(AtomicU32::new(0));
    let count_done = done.clone();
    let workers = start_workers(count(1), move |worker| {
        let done = count_done.clone();
        async move {
            worker.give(0, || async { panic!("a job has a bug") });
            worker.give(0, || -> std::future::Ready<()> { panic!("the next one") });
            let last = done.clone();
            worker.give(0, || async move {
                last.fetch_add(1, Ordering::SeqCst);
            });
            while done.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        }
    });
    let panicked = workers.unwrap().join().unwrap_err();
    assert_eq!(panicked.message, "a job has a bug");
    assert_eq!(done.load(Ordering::SeqCst), 1);
}

/// Sleeps, a deadline and a cancellation from another thread, in real time:
/// what is asserted holds however slow the machine is.
#[test]
#[cfg_attr(miri, ignore = "a tokio runtime on threads")]
fn turns_read_the_machines_time() {
    let workers = start_workers(count(1), |_| async {
        let s = Script::new();
        let hour = s.add([defer(Say("deferred")), Sleep(3_600_000)]);
        let short = s.add([Sleep(5), Return(5)]);
        let runtime = Runtime::builder(s.descs().clone(), s.clone())
            .clock(Arc::new(SystemClock))
            .build();
        let run = |turn: ryo_rt::task::TurnBuilder, f| {
            let s = s.clone();
            turn.run([], async move |task: Task<'_>, []| {
                s.call_in(&task, f).await
            })
        };
        let begun = std::time::Instant::now();
        let turn = run(runtime.turn(TurnKind::Request), short);
        assert_eq!(turn.await, TurnEnd::Value(5));
        assert!(begun.elapsed() >= Duration::from_millis(5));

        let turn = runtime.turn(TurnKind::Request).timeout(ms(5));
        let late = TurnFailure::Signal(SignalKind::Deadline);
        assert_eq!(run(turn, hour).await, TurnEnd::Failed(late));

        let turn = run(runtime.turn(TurnKind::Request), hour);
        let canceller = turn.canceller();
        std::thread::spawn(move || {
            std::thread::sleep(ms(5));
            canceller.cancel();
        });
        let gone = TurnFailure::Signal(SignalKind::Cancel);
        assert_eq!(turn.await, TurnEnd::Failed(gone));
        assert_eq!(s.said(), ["deferred", "deferred"]);
    });
    workers.unwrap().join().unwrap();
}

/// Two turns on one worker: while the first does what `busy` says for ever,
/// or as good as that, the second comes to its end.
fn shares_the_worker(busy: impl FnOnce(&Rc<Script>) -> u32) {
    let s = Script::new();
    let busy = busy(&s);
    let other = s.add([Pause, Pause, Pause, Say("the other"), Return(1)]);
    let runtime = Runtime::builder(s.descs().clone(), s.clone()).build();
    let run = |f| {
        let s = s.clone();
        let turn = runtime.turn(TurnKind::Request);
        turn.run([], async move |task: Task<'_>, []| {
            s.call_in(&task, f).await
        })
    };
    let (busy, other) = (run(busy), run(other));
    let stop = busy.canceller();
    let tokio = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&tokio, async {
        let busy = tokio::task::spawn_local(busy);
        let other = tokio::task::spawn_local(other);
        assert_eq!(other.await.unwrap(), TurnEnd::Value(1));
        stop.cancel();
        assert_eq!(busy.await.unwrap(), ended(SignalKind::Cancel));
    });
    assert_eq!(s.said(), ["the other"]);
    assert_eq!(runtime.live_tasks(), 0);
}

#[test]
#[cfg_attr(miri, ignore = "a tokio runtime")]
fn a_loop_leaves_the_worker_to_other_turns() {
    shares_the_worker(|s| s.add([Loop(u32::MAX)]));
}

/// Its branches end at once, so something of the turn is always ready.
#[test]
#[cfg_attr(miri, ignore = "a tokio runtime")]
fn a_turn_that_is_always_ready_leaves_the_worker_to_others() {
    shares_the_worker(|s| {
        let nothing = s.add([]);
        let step = Parallel(vec![nothing, nothing]);
        s.add(vec![step; 200_000])
    });
}

/// A test clock over the machine's, advanced in parts by somebody else while
/// the turn waits: each part wakes it, and only the last ends its time.
#[test]
#[cfg_attr(miri, ignore = "a tokio runtime")]
fn a_clock_that_is_advanced_ends_the_time_of_a_turn() {
    let s = Script::new();
    let hours = s.add([defer(Sleep(3_600_000)), Sleep(36_000_000)]);
    let clock = Arc::new(TestClock::new());
    let runtime = Runtime::builder(s.descs().clone(), s.clone())
        .clock(clock.clone())
        .build();
    let turn = runtime.turn(TurnKind::Request).timeout(ms(3_600_000));
    let turn = turn.run([], async move |task: Task<'_>, []| {
        s.call_in(&task, hours).await
    });
    let signals = turn.signals().clone();
    let tokio = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&tokio, async {
        let turn = tokio::task::spawn_local(turn);
        let advance = async |minutes: i64| {
            let d = ryo_rt::layout::Duration(minutes * 60_000_000);
            clock.advance(d).unwrap();
            for _ in 0..4 {
                tokio::task::yield_now().await;
            }
        };
        advance(0).await;
        for _ in 0..3 {
            advance(19).await;
            assert_eq!(signals.unwinding(), None);
        }
        advance(4).await;
        assert_eq!(signals.unwinding(), Some(SignalKind::Deadline));
        assert!(!turn.is_finished());
        // Its deferred code sleeps for longer than it has to unwind.
        advance(1).await;
        assert_eq!(turn.await.unwrap(), TurnEnd::Abandoned);
    });
    assert_eq!(runtime.live_tasks(), 0);
}

/// A yield is behind all that is ready on the worker, also one of a turn
/// inside another: of two turns that yield all the time each has one step for
/// each of the other's.
#[test]
#[cfg_attr(miri, ignore = "a tokio runtime")]
fn turns_that_yield_go_by_turns() {
    for inside in [false, true] {
        let s = Script::new();
        let steps = Rc::new(Cell::new(0));
        let count = steps.clone();
        let step = does(move |_| count.set(count.get() + 1));
        let busy = s.add(vec![[step, Sleep(0)]; 50].concat());
        let busy = match inside {
            false => busy,
            true => s.add([s.turn_inside(busy, |turn| turn)]),
        };
        let seen = Rc::new(std::cell::RefCell::new(vec![]));
        let see = seen.clone();
        let look = does(move |_| see.borrow_mut().push(steps.get()));
        let other = s.add(vec![[look, Sleep(0)]; 20].concat());

        let runtime = Runtime::builder(s.descs().clone(), s.clone()).build();
        let run = |f| {
            let s = s.clone();
            let turn = runtime.turn(TurnKind::Request);
            turn.run([], async move |task: Task<'_>, []| {
                s.call_in(&task, f).await
            })
        };
        let (busy, other) = (run(busy), run(other));
        let tokio = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&tokio, async {
            let turns = [busy, other].map(tokio::task::spawn_local);
            for turn in turns {
                turn.await.unwrap();
            }
        });
        // The one that was given first may have begun first.
        let from = seen.borrow()[0];
        let expected: Vec<i32> = (from..from + 20).collect();
        assert_eq!(*seen.borrow(), expected, "inside: {inside}");
    }
}

// ── The stack ──────────────────────────────────────────────────────────────

/// How one level of a deep recursion calls the next.
#[derive(Clone, Copy)]
enum Through {
    /// A native that calls a function value back.
    Native,
    Parallel,
    /// Both by turns.
    Both,
}

/// Runs functions that nest `depth` deep, on a thread with the stack of a
/// worker. The innermost one runs `last`. Each has deferred code.
///
/// Only the innermost waits: each wait of a chain of natives is made anew at
/// each level around it, so a wait at each level would take the square of the
/// depth, and no more of the stack.
fn nested(through: Through, depth: u64, last: &'static [Last], look: fn(TurnEnd<i64>, usize)) {
    on_a_large_stack(move || {
        let s = Script::new();
        let left = Rc::new(Cell::new(depth - 1));
        let last = s.add(last.iter().map(|s| s.step()).collect::<Vec<_>>());
        // Function 1 and 2 call each other, or themselves.
        let next = move |own, other| match through {
            Through::Both => other,
            _ => own,
        };
        for (own, other) in [(1, 2), (2, 1)] {
            let back = s.calls_back(next(own, other), Duration::ZERO);
            let end = s.calls_back(last, Duration::ZERO);
            let (Native(back), Native(end)) = (back, end) else {
                unreachable!();
            };
            let (left, ids) = (left.clone(), s.ids);
            let by_native = own == 1 && !matches!(through, Through::Parallel);
            let step = native(move |cx| match left.get() {
                1 => {
                    left.set(0);
                    end(cx)
                }
                n => {
                    left.set(n - 1);
                    if by_native || matches!(through, Through::Native) {
                        return back(cx);
                    }
                    let branch = closure(cx, ids.block, next(own, other));
                    let mut out = Results::new(&mut [], ResultShape::Void);
                    parallel(cx, &mut out, vec![branch], |_, _, _| Status::Done)
                }
            });
            assert_eq!(s.add([defer(Say("deferred")), step, Return(1)]), own);
        }
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Test).timeout(ms(10));
        let end = s.run(&sim, turn, 1);
        look(end, s.said().len());
    });
}

/// What the innermost function does, for another thread.
enum Last {
    Pause,
    Forever,
    FailA,
}

impl Last {
    fn step(&self) -> Step {
        match self {
            Last::Pause => Pause,
            Last::Forever => Sleep(60_000),
            Last::FailA => FailA,
        }
    }
}

const ALL: [Through; 3] = [Through::Native, Through::Parallel, Through::Both];
/// As deep as calls can nest. Miri has a stack of its own and takes minutes
/// for that many levels, so it checks fewer.
const DEEPEST: u64 = if cfg!(miri) {
    40
} else {
    ryo_rt::signal::MAX_DEPTH
};

#[test]
fn the_deepest_calls_wait_and_give_their_values() {
    for through in ALL {
        let last = &[Last::Pause, Last::Pause, Last::Pause];
        nested(through, DEEPEST, last, |end, deferred| {
            assert_eq!(end, TurnEnd::Value(1));
            assert_eq!(deferred, DEEPEST as usize - 1);
        });
    }
}

#[test]
fn the_deepest_calls_fail_from_the_inside() {
    for through in ALL {
        nested(
            through,
            DEEPEST,
            &[Last::Pause, Last::FailA],
            |end, deferred| {
                assert_eq!(end, failed("A"));
                assert_eq!(deferred, DEEPEST as usize - 1);
            },
        );
    }
}

#[test]
fn the_deepest_calls_are_stopped_by_a_signal() {
    for through in ALL {
        nested(
            through,
            DEEPEST,
            &[Last::Pause, Last::Forever],
            |end, deferred| {
                assert_eq!(end, ended(SignalKind::Deadline));
                assert_eq!(deferred, DEEPEST as usize - 1);
            },
        );
    }
}

/// The call that would make one frame more fails.
#[test]
#[cfg_attr(miri, ignore = "2,000 levels take minutes")]
fn one_call_more_than_the_deepest_is_a_fault() {
    for through in ALL {
        nested(through, DEEPEST + 1, &[Last::Pause], |end, deferred| {
            assert_eq!(faulted(&end).kind, FaultKind::StackOverflow);
            assert_eq!(deferred, DEEPEST as usize);
        });
    }
}

/// Everything goes at once, from the outside in.
#[test]
fn the_deepest_calls_are_dropped() {
    on_a_large_stack(|| {
        for deeper in [
            |s: &Rc<Script>| s.calls_back(0, Duration::ZERO),
            |_: &Rc<Script>| Parallel(vec![0]),
        ] {
            let s = Script::new();
            let left = Rc::new(Cell::new(DEEPEST - 1));
            let last = left.clone();
            s.add([
                native(move |cx| match last.get() {
                    0 => {
                        let nap = cx.task().unwrap().sleep(ms(60_000));
                        cx.wait(Box::pin(async move {
                            nap.await;
                            Completion::Ready(Value::Void)
                        }))
                    }
                    n => {
                        last.set(n - 1);
                        Status::Done
                    }
                }),
                deeper(&s),
            ]);
            let sim = s.sim();
            let turn = sim.runtime().turn(TurnKind::Test);
            let script = s.clone();
            let turn = turn.run([], async move |task: Task<'_>, []| {
                script.call_in(&task, 0).await
            });
            let mut turn = Box::pin(turn);
            let mut cx = Context::from_waker(Waker::noop());
            while sim.time().timers() == 0 {
                assert!(turn.as_mut().poll(&mut cx).is_pending());
            }
            assert_eq!(left.get(), 0);
            drop(turn);
            nothing_is_left(&sim);
        }
    });
}
