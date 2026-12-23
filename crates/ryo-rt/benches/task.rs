//! What tasks cost.
//!
//! *Memory*, printed before the times and asserted: what a child suspended in
//! `sleep` adds to the heap, with the machine's time and tokio's timers, as
//! one of 1,000 branches of a `parallel_map`: at most 2 KiB. The region's
//! chunks are not in it; what the back end of [`ryo_rt::task::testing`] keeps
//! for a call that waits is. And what a turn suspended in `sleep` takes.
//!
//! *Times*, all in one turn, whose region and table are made before. It has a
//! deadline, as a request has, so each wait reads the clock:
//!
//! - `parallel/n`: a `parallel` of `n` branches that end at once, as a native
//!   calls it: at most 1 µs for each branch, whose throughput is therefore to
//!   be at least 1 Melem/s.
//! - `readers/n`: the same of `n` branches that read one context, which the
//!   first computes while the others wait. What a branch costs does not grow
//!   with `n`.
//! - `call`: a call of one of those branches alone, from the turn's body
//!   through the back end of the tests, which each branch above has in it.
//! - `step`: one check of a loop, by the budget alone.
//! - `slow check`: one that goes on, and `yield`: one that suspends the task
//!   while nothing else is ready, until it goes on.
//! - `copy_out 16 str`: a list of 16 strings of 16 bytes copied out of a
//!   region into another.
//!
//! Run it with `cargo bench -p ryo-rt --bench task`.

#![warn(clippy::undocumented_unsafe_blocks)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::future::Future;
use std::hint::black_box;
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Waker};
use std::time::{Duration, Instant};

use criterion::{Criterion, Throughput};
use ryo_rt::abi::{
    Args, CallArg, Called, Completion, Failure, Native, NativeCx, NativeSig, NewObj, Owned, Param,
    ResultShape, Results, Status, Value,
};
use ryo_rt::desc::{DescId, DescTable, FieldDecl, Kind, Ret, TyRef};
use ryo_rt::layout::{Scalar, ScalarKind, Slot};
use ryo_rt::rc::copy_out;
use ryo_rt::region::{Region, RegionHost};
use ryo_rt::signal::CheckMode;
use ryo_rt::task::testing::Program;
use ryo_rt::task::{
    Checked, ReadContext, Runtime, Task, TurnEnd, TurnKind, parallel, parallel_map,
};

/// `System`, with what this thread takes and gives back noted.
struct Counting;

thread_local! {
    /// The bytes this thread took, less those it gave back.
    static HELD: Cell<isize> = const { Cell::new(0) };
}

// SAFETY: every call goes to `System` unchanged. The note is a plain cell of
// the thread, set up at compile time and without a destructor, so taking it
// allocates nothing and is allowed at any time.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        HELD.set(HELD.get() + layout.size() as isize);
        // SAFETY: the caller's promise is the one `System` asks for.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        HELD.set(HELD.get() - layout.size() as isize);
        // SAFETY: as above, and `block` came from `System`.
        unsafe { System.dealloc(block, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The image: `() -> int` and `(int) -> int`, as values that capture nothing,
/// and `[int]` and `[str]`.
struct Image {
    program: Rc<Program>,
    block: DescId,
    each: DescId,
    ints: DescId,
    texts: DescId,
}

impl Image {
    fn new() -> Image {
        let mut b = DescTable::builder();
        let int = TyRef::of(DescId::INT);
        let mut closure = |name: &str, params: &[TyRef]| {
            let function = b.add(
                name,
                Kind::Function {
                    params: params.into(),
                    result: Ret::Value(int),
                },
            );
            let captures: Box<[FieldDecl]> = Box::new([]);
            b.add(name, Kind::Closure { function, captures })
        };
        let (block, each) = (closure("() -> int", &[]), closure("(int) -> int", &[int]));
        let ints = b.add("[int]", Kind::List { elem: int });
        let texts = b.add(
            "[str]",
            Kind::List {
                elem: TyRef::of(DescId::STR),
            },
        );
        Image {
            program: Rc::new(Program::new(Arc::new(b.build().unwrap()))),
            block,
            each,
            ints,
            texts,
        }
    }

    fn runtime(&self) -> Runtime {
        Runtime::builder(self.program.descs().clone(), self.program.clone()).build()
    }

    /// Runs `body` in a turn with a deadline, as a worker runs it: a task of a
    /// `LocalSet`.
    fn run<T: 'static>(
        &self,
        body: impl for<'r> AsyncFnOnce(Task<'r>) -> Result<T, Failure<'r>> + 'static,
    ) -> T {
        let turn = self
            .runtime()
            .turn(TurnKind::Test)
            .timeout(Duration::from_secs(3_600))
            .run([], async move |task: Task<'_>, []| body(task).await);
        let local = tokio::task::LocalSet::new();
        let ended = local.block_on(&timers(), async {
            tokio::task::spawn_local(turn).await.expect("no panic")
        });
        match ended {
            TurnEnd::Value(v) => v,
            TurnEnd::Failed(failure) => panic!("the turn failed: {failure:?}"),
            TurnEnd::Abandoned => panic!("the turn was dropped"),
        }
    }
}

/// A tokio runtime with timers and nothing else.
fn timers() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("a runtime")
}

/// Sleeps for an hour.
fn nap<'r>(cx: &mut NativeCx<'_, 'r>) -> Status {
    let nap = cx.task().unwrap().sleep(Duration::from_secs(3_600));
    cx.wait(Box::pin(async move {
        nap.await;
        Completion::Ready(Value::Scalar(Scalar::Int(0)))
    }))
}

/// The bytes that a turn holds in which `children` branches sleep, or its
/// first task if there are none, without the region's chunks.
fn suspended(children: usize) -> isize {
    let image = Image::new();
    let nap = image.program.function(|cx, _, _| nap(cx));
    let (each, ints) = (image.each, image.ints);
    let sleep_all = image.program.function(move |cx, _, out| {
        if children == 0 {
            return self::nap(cx);
        }
        let desc = &cx.descs()[ints];
        let mut items = NewObj::list(cx, desc, children).unwrap();
        for i in 0..children {
            items.push_scalar(Scalar::Int(i as i64)).unwrap();
        }
        let items = items.finish().unwrap();
        let desc = &cx.descs()[each];
        let function = NewObj::closure(cx, desc, nap).unwrap().finish().unwrap();
        parallel_map(cx, out, items, i64::MAX, function, |_, _, _| Status::Done)
    });
    let tokio = timers();
    let _entered = tokio.enter();
    let runtime = image.runtime();
    let chunks = Rc::new(Cell::new(0));
    let before = HELD.get();
    let turn = runtime.turn(TurnKind::Request).run([], {
        let (program, chunks) = (image.program.clone(), chunks.clone());
        async move |task: Task<'_>, []| {
            let block = task.with_cx(|cx| program.value(cx, image.block, sleep_all));
            let mut call = pin!(task.call(&block, vec![]));
            std::future::poll_fn(|cx| {
                chunks.set(task.region().stats().chunk_bytes as isize);
                call.as_mut().poll(cx)
            })
            .await
            .map(|_| ())
        }
    });
    let mut turn = pin!(turn);
    let mut cx = Context::from_waker(Waker::noop());
    // One poll starts the children, and one lets them run up to their sleep.
    for _ in 0..4 {
        assert!(turn.as_mut().poll(&mut cx).is_pending());
    }
    assert_eq!(runtime.live_tasks(), 1 + children);
    HELD.get() - before - chunks.get()
}

/// What a child may add.
const MOST: isize = 2 << 10;

fn memory() {
    let (turn, children) = (suspended(0), suspended(1_000));
    let child = (children - turn) / 1_000;
    println!("a suspended turn:  {turn} bytes, without its region's chunks");
    println!("a suspended child: {child} bytes, of {MOST} at most");
    assert!(child <= MOST, "a child takes {child} bytes");
}

/// `(f, n)`: a `parallel` of `n` branches that call `f`.
struct Fan;

const INT: Slot = Slot::scalar(ScalarKind::Int);

impl Native for Fan {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::new(Slot::REF), Param::new(INT)],
        ResultShape::Value(INT),
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let branch = args.own(0).expect("a function value");
        let branches = vec![branch; args.int(1) as usize];
        parallel(cx, out, branches, |_, out, values| {
            out.put_int(values.len() as i64).expect("an int");
            Status::Done
        })
    }
}

/// Reads the context of number 0. The first who does computes it, which takes
/// until the others have had their turn.
fn read<'r>(cx: &mut NativeCx<'_, 'r>) -> Status {
    const ONE: Value<'static> = Value::Scalar(Scalar::Int(1));
    let task = cx.task().unwrap().clone();
    match task.read_context(0) {
        ReadContext::Here(_) => cx.wait(Box::pin(async { Completion::Ready(ONE) })),
        ReadContext::Compute(computing) => {
            let nap = task.sleep(Duration::ZERO);
            cx.wait(Box::pin(async move {
                nap.await;
                computing.report(Ok(&ONE));
                Completion::Ready(ONE)
            }))
        }
        ReadContext::Wait(ready) => cx.wait(Box::pin(async move {
            ready.await;
            Completion::Ready(ONE)
        })),
    }
}

/// Starts a continuation turn with a deadline of its own, which ends at once,
/// and yields.
fn start<'r>(cx: &mut NativeCx<'_, 'r>) -> Status {
    let task = cx.task().unwrap().clone();
    let turn = task.continuation().timeout(Duration::from_secs(60));
    turn.start(async |_| Ok(()));
    let nap = task.sleep(Duration::ZERO);
    cx.wait(Box::pin(async move {
        nap.await;
        Completion::Ready(Value::Scalar(Scalar::Int(1)))
    }))
}

/// Times `iters` calls of [`Fan`] with `n` branches that run `ends`, each call
/// with contexts of its own if `anew`. The body calls the native itself, as a
/// frame of a back end does, so that a call of a function value counts for
/// each branch and for nothing else.
fn branches(image: &Image, ends: u32, anew: bool, n: usize, iters: u64) -> Duration {
    let (program, block) = (image.program.clone(), image.block);
    image.run(async move |task| {
        let branch = task.with_cx(|cx| program.value(cx, block, ends));
        let n = CallArg::scalar(Scalar::Int(n as i64));
        let begun = Instant::now();
        for _ in 0..iters {
            let _scope = anew.then(|| task.with_contexts(Vec::new()));
            let mut called = task.with_cx(|cx| {
                cx.call_native::<Fan>(&[CallArg::owned(&branch), n], None)
                    .expect("its arguments")
            });
            loop {
                match called {
                    Called::Done(v) => break drop(black_box(v)),
                    Called::Failed(failure) => return Err(failure),
                    Called::Waiting(call) => {
                        let resumed = call.wait().await;
                        called = task.with_cx(|cx| cx.resume(resumed));
                    }
                }
            }
        }
        Ok(begun.elapsed())
    })
}

/// Times `iters` calls of the function `f`.
fn calls(image: &Image, f: u32, iters: u64) -> Duration {
    let (program, block) = (image.program.clone(), image.block);
    image.run(async move |task| {
        let f = task.with_cx(|cx| program.value(cx, block, f));
        let begun = Instant::now();
        for _ in 0..iters {
            black_box(task.call(&f, vec![]).await?);
        }
        Ok(begun.elapsed())
    })
}

fn texts<'r>(cx: &mut NativeCx<'_, 'r>, ty: DescId) -> Owned<'r> {
    let desc = &cx.descs()[ty];
    let mut list = NewObj::list(cx, desc, 16).unwrap();
    for i in 0..16 {
        let text = format!("the string {i:5}");
        let desc = &cx.descs()[DescId::STR];
        let text = NewObj::byte_string(cx, desc, text.as_bytes()).unwrap();
        list.push(text).unwrap();
    }
    list.finish().unwrap()
}

fn times(c: &mut Criterion) {
    let image = Image::new();
    let ends = image.program.function(|_, _, out| {
        out.put_int(1).unwrap();
        Status::Done
    });
    let mut group = c.benchmark_group("task/parallel");
    for n in [1usize, 2, 8, 64] {
        group.throughput(Throughput::Elements(n as u64));
        group.bench_function(n.to_string(), |b| {
            b.iter_custom(|iters| branches(&image, ends, false, n, iters));
        });
    }
    group.finish();
    // What each of many costs must not grow with their number.
    let reads = image.program.function(|cx, _, _| read(cx));
    let starts = image.program.function(|cx, _, _| start(cx));
    for (name, each) in [("task/readers", reads), ("task/starters", starts)] {
        let mut group = c.benchmark_group(name);
        for n in [1_000usize, 8_000] {
            group.throughput(Throughput::Elements(n as u64));
            group.sample_size(10).bench_function(n.to_string(), |b| {
                b.iter_custom(|iters| branches(&image, each, true, n, iters));
            });
        }
        group.finish();
    }
    c.bench_function("task/call", |b| {
        b.iter_custom(|iters| calls(&image, ends, iters));
    });

    c.bench_function("task/step", |b| {
        b.iter_custom(|iters| {
            image.run(async move |task| {
                let budget = &task.words().budget;
                let mut slow_checks = 0u64;
                let begun = Instant::now();
                for _ in 0..iters {
                    let (next, slow) = budget.get().step(true);
                    budget.set(black_box(next));
                    if slow {
                        slow_checks += 1;
                        if let Checked::Wait(turn) = task.slow_check(true, CheckMode::Deliver) {
                            black_box(turn.await);
                        }
                    }
                }
                black_box(slow_checks);
                Ok(begun.elapsed())
            })
        });
    });

    // `suspending` says whether the check may yield.
    for (name, suspending) in [("task/slow check", false), ("task/yield", true)] {
        c.bench_function(name, |b| {
            b.iter_custom(|iters| {
                image.run(async move |task| {
                    let begun = Instant::now();
                    for _ in 0..iters {
                        let budget = &task.words().budget;
                        budget.set(budget.get().spend());
                        match task.slow_check(suspending, CheckMode::Deliver) {
                            Checked::Wait(turn) => drop(black_box(turn.await)),
                            Checked::GoOn => {}
                            Checked::Fail(kind) => return Err(Failure::Signal(kind)),
                        }
                    }
                    Ok(begun.elapsed())
                })
            });
        });
    }

    c.bench_function("task/copy_out 16 str", |b| {
        b.iter_custom(|iters| {
            let texts_of = image.texts;
            image.run(async move |task| {
                let list = task.with_cx(|cx| texts(cx, texts_of));
                let to = Region::new();
                let host = RegionHost::new(&to, task.descs());
                let begun = Instant::now();
                for _ in 0..iters {
                    drop(black_box(copy_out(list.val(), &host, &[]).unwrap()));
                }
                Ok(begun.elapsed())
            })
        });
    });
}

fn main() {
    memory();
    let mut criterion = Criterion::default()
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(1))
        .configure_from_args();
    times(&mut criterion);
    criterion.final_summary();
}
