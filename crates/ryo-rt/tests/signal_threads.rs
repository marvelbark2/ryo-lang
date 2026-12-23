//! What other threads and old wakers do to a turn: whatever they say while it
//! runs, goes to sleep, or has ended, no wake-up is lost and none does harm.

mod task_support;

use std::cell::RefCell;
use std::pin::pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::Duration;

use ryo_rt::abi::SignalKind::Cancel;
use ryo_rt::abi::{Completion, Value};
use ryo_rt::layout::Duration as Micros;
use ryo_rt::signal::Canceller;
use ryo_rt::task::testing::TestTime;
use ryo_rt::task::{Runtime, Task, TurnEnd, TurnKind};
use ryo_rt::time::TestClock;
use task_support::*;

struct Parked {
    thread: Thread,
    woken: AtomicBool,
}

impl Wake for Parked {
    fn wake(self: Arc<Self>) {
        self.woken.store(true, Ordering::Release);
        self.thread.unpark();
    }
}

/// Polls `future` whenever it is woken, and at no other time. One that nobody
/// wakes for far longer than any wake-up takes has lost one.
fn block_on<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    let parked = Arc::new(Parked {
        thread: thread::current(),
        woken: AtomicBool::new(false),
    });
    let waker = Waker::from(parked.clone());
    loop {
        if let Poll::Ready(v) = future.as_mut().poll(&mut Context::from_waker(&waker)) {
            return v;
        }
        while !parked.woken.swap(false, Ordering::Acquire) {
            let begun = std::time::Instant::now();
            thread::park_timeout(Duration::from_secs(60));
            let woken = parked.woken.load(Ordering::Relaxed);
            assert!(
                woken || begun.elapsed() < Duration::from_secs(60),
                "nobody has woken the turn"
            );
        }
    }
}

/// A runtime whose time goes on when the clock is advanced, on any thread.
fn runtime(s: &Rc<Script>) -> (Runtime, Arc<TestClock<Arc<TestTime>>>) {
    let clock = Arc::new(TestClock::with_base(Arc::new(TestTime::new())));
    let runtime = Runtime::builder(s.descs().clone(), s.clone());
    (runtime.clock(clock.clone()).build(), clock)
}

/// The cancellation comes at any moment of the turn's first steps: before it
/// is polled, while it runs, when it is just going to sleep, and later.
#[test]
fn a_cancellation_is_never_lost() {
    let s = Script::new();
    let sleeps = s.add([Pause, Sleep(3_600_000), Say("not reached")]);
    let loops = s.add([Loop(u32::MAX), Say("not reached")]);
    let both = s.add([Parallel(vec![sleeps, sleeps]), Say("not reached")]);
    let inside = s.add([s.turn_inside(sleeps, |t| t), Pause, Say("not reached")]);
    let (runtime, _) = runtime(&s);
    let (give, given) = mpsc::channel::<(Canceller, u32)>();
    let other = thread::spawn(move || {
        for (canceller, spins) in given {
            for _ in 0..spins {
                std::hint::spin_loop();
            }
            canceller.cancel();
        }
    });
    let rounds = if cfg!(miri) { 12 } else { 4_000 };
    for round in 0..rounds {
        for f in [sleeps, loops, both, inside] {
            let turn = runtime.turn(TurnKind::Request);
            let canceller = turn.signals().canceller();
            let script = s.clone();
            let turn = turn.run([], async move |task: Task<'_>, []| {
                script.call_in(&task, f).await
            });
            give.send((canceller, round % 997 * 3)).unwrap();
            assert_eq!(block_on(turn), ended(Cancel));
        }
    }
    drop(give);
    other.join().unwrap();
    let said = s.said();
    assert!(!said.iter().any(|line| line == "not reached"));
    assert_eq!(runtime.live_tasks(), 0);
}

/// Each sleep is over with one step of the clock, which comes while the turn
/// sets its timer to it.
#[test]
fn a_timer_that_rings_while_it_is_set_is_never_lost() {
    let s = Script::new();
    let (runtime, clock) = runtime(&s);
    let (give, given) = mpsc::channel::<u32>();
    let other = thread::spawn(move || {
        for spins in given {
            for _ in 0..spins {
                std::hint::spin_loop();
            }
            clock.advance(Micros(1_000)).unwrap();
        }
    });
    let rounds = if cfg!(miri) { 20 } else { 10_000 };
    let count = Rc::new(std::cell::Cell::new(0));
    let nap = native(move |cx| {
        let nap = cx.task().unwrap().sleep(ms(1));
        count.set(count.get() + 1);
        give.send(count.get() % 997).unwrap();
        cx.wait(Box::pin(async move {
            nap.await;
            Completion::Ready(Value::Void)
        }))
    });
    let f = s.add(vec![nap; rounds]);
    let script = s.clone();
    let turn = runtime.turn(TurnKind::Request);
    let turn = turn.timeout(ms(rounds as u64 + 1_000));
    let turn = turn.run([], async move |task: Task<'_>, []| {
        script.call_in(&task, f).await
    });
    assert_eq!(block_on(turn), TurnEnd::Value(0));
    // The step that waits has the sender.
    drop(s);
    drop(runtime);
    other.join().unwrap();
}

/// The time to unwind runs out while the turn is polled: it is not left to
/// sleep.
#[test]
fn time_that_passes_during_a_poll_is_seen() {
    let s = Script::new();
    let (runtime, clock) = runtime(&s);
    let passes = does(move |_| clock.advance(Micros(31_000_000)).unwrap());
    let last = s.add([passes, Sleep(3_600_000), Say("not reached")]);
    let f = s.add([defer(Call(last)), Sleep(3_600_000)]);
    let script = s.clone();
    let turn = runtime.turn(TurnKind::Request);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        script.call_in(&task, f).await
    });
    turn.canceller().cancel();
    assert_eq!(block_on(turn), TurnEnd::Abandoned);
    assert_eq!(runtime.live_tasks(), 0);
}

/// Counts how often it is woken.
struct Count(AtomicUsize);

impl Wake for Count {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// It gives way to others with branches that are ready, and says that it has
/// more to do; and says nothing while all of them wait.
#[test]
fn a_turn_is_woken_exactly_while_it_has_work() {
    const BRANCHES: usize = if cfg!(miri) { 200 } else { 1_000 };
    let s = Script::new();
    let (runtime, clock) = runtime(&s);
    let branch = s.add([Sleep(5)]);
    let f = s.add([Parallel(vec![branch; BRANCHES])]);
    let script = s.clone();
    let turn = runtime.turn(TurnKind::Request);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        script.call_in(&task, f).await
    });
    let mut turn = pin!(turn);
    let wakes = Arc::new(Count(AtomicUsize::new(0)));
    let waker = Waker::from(wakes.clone());
    let mut cx = Context::from_waker(&waker);
    let mut polls = [0; 2];
    let mut end = Poll::Pending;
    for polls in &mut polls {
        while end.is_pending() {
            end = turn.as_mut().poll(&mut cx);
            *polls += 1;
            if wakes.0.swap(0, Ordering::Relaxed) == 0 {
                break;
            }
        }
        clock.advance(Micros(5_000)).unwrap();
    }
    assert_eq!(end, Poll::Ready(TurnEnd::Value(0)));
    // It takes several polls to go round them, and none for nothing.
    for polls in polls {
        assert!((2..=BRANCHES / 100 + 2).contains(&polls), "{polls} polls");
    }
}

/// Counts its polls, and keeps the waker of each.
struct Keeps {
    polls: Rc<std::cell::Cell<u32>>,
    wakers: Rc<RefCell<Vec<Waker>>>,
    until: u32,
}

impl Future for Keeps {
    type Output = ();

    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        self.polls.set(self.polls.get() + 1);
        self.wakers.borrow_mut().push(cx.waker().clone());
        match self.polls.get() >= self.until {
            true => Poll::Ready(()),
            false => Poll::Pending,
        }
    }
}

/// The wakers of tasks that have ended are used for later ones: a count that
/// somebody has kept wakes nobody else, and takes no wake-up away.
#[test]
fn an_old_waker_wakes_no_later_task() {
    let s = Script::new();
    let (runtime, _) = runtime(&s);
    let wakers = Rc::new(RefCell::new(Vec::new()));
    let polls = Rc::new(std::cell::Cell::new(0));
    let step = |until| {
        let (polls, wakers) = (polls.clone(), wakers.clone());
        waits(move |_| {
            polls.set(0);
            let (polls, wakers) = (polls.clone(), wakers.clone());
            Keeps {
                polls,
                wakers,
                until,
            }
        })
    };
    let first = s.add([step(1)]);
    let second = s.add([step(2)]);
    let f = s.add([Parallel(vec![first]), Parallel(vec![second])]);
    let script = s.clone();
    let turn = runtime.turn(TurnKind::Request);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        script.call_in(&task, f).await
    });
    let mut turn = Box::pin(turn);
    let wakes = Arc::new(Count(AtomicUsize::new(0)));
    let waker = Waker::from(wakes.clone());
    let mut cx = Context::from_waker(&waker);
    let mut poll = || {
        while wakes.0.swap(0, Ordering::Relaxed) > 0 {
            if turn.as_mut().poll(&mut cx).is_ready() {
                return true;
            }
        }
        false
    };
    wakes.0.store(1, Ordering::Relaxed);
    assert!(!poll(), "the second branch waits");
    let [old, new] = [0, 1].map(|i| wakers.borrow()[i].clone());
    assert_eq!(wakers.borrow().len(), 2);
    for _ in 0..3 {
        old.wake_by_ref();
        assert!(!poll());
        assert_eq!(polls.get(), 1, "the later task was not polled");
    }
    // From another thread, and more than once.
    let wake = new.clone();
    thread::spawn(move || {
        wake.wake_by_ref();
        wake.wake();
    })
    .join()
    .unwrap();
    old.wake_by_ref();
    assert!(poll(), "the turn has ended");
    assert_eq!(polls.get(), 2);
    // Nobody is there any more.
    drop(poll);
    for waker in wakers.take() {
        waker.wake();
    }
    old.wake();
    new.wake();
    drop(turn);
    assert_eq!(runtime.live_tasks(), 0);
}
