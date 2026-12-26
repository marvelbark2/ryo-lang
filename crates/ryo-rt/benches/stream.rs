//! What an item of a stream costs on its way from the producer to the reader,
//! both in one turn, whose region and table are made before.
//!
//! - `item`: a producer in Rust that sends numbers, and a reader in Rust: at
//!   most 300 ns for each item. Every second one is taken from the sender that
//!   waits; for the others the reader waits, and then the producer.
//! - `natives`: the same as a program has it, in the back end of
//!   [`ryo_rt::task::testing`]: a block that calls the native `send` for each
//!   item, and a loop over [`Reader::next`].
//! - `source`: a source in Rust that always has an item. It starts no turn.
//! - `map`: `item` through one `map`: a second turn, and a call of a function
//!   value for each item.
//!
//! Run it with `cargo bench -p ryo-rt --bench stream`.

use std::hint::black_box;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use criterion::{Criterion, Throughput};
use ryo_rt::abi::{
    CallArg, CallTypes, Called, Completion, Failure, HeldFuture, Native, NativeCx, Owned, Results,
    Status, Value,
};
use ryo_rt::desc::{DescId, DescTable, FieldDecl, Kind, OpaqueClass, Ret, TyRef};
use ryo_rt::layout::Scalar;
use ryo_rt::stream::{
    Next, Producer, Read, Reader, Sender, Source, from_producer, from_source, natives,
};
use ryo_rt::task::testing::Program;
use ryo_rt::task::{Runtime, Task, TurnEnd, TurnKind};

/// The image: `stream<int>`, its sink, and the function values.
struct Image {
    program: Rc<Program>,
    stream: DescId,
    /// `(Sink<int>) -> void`.
    block: DescId,
    /// `(int) -> int`.
    each: DescId,
}

impl Image {
    fn new() -> Image {
        let mut b = DescTable::builder();
        let int = TyRef::of(DescId::INT);
        let stream = b.add("stream<int>", Kind::Stream { item: int });
        let sink = Kind::Opaque {
            class: OpaqueClass::Handle,
        };
        let sink = TyRef::of(b.add("Sink<int>", sink));
        let mut closure = |name: &str, params: &[TyRef], result: Ret| {
            let params = params.into();
            let function = b.add(name, Kind::Function { params, result });
            let captures: Box<[FieldDecl]> = Box::new([]);
            b.add(name, Kind::Closure { function, captures })
        };
        let block = closure("(Sink<int>) -> void", &[sink], Ret::Void);
        let each = closure("(int) -> int", &[int], Ret::Value(int));
        Image {
            program: Rc::new(Program::new(Arc::new(b.build().unwrap()))),
            stream,
            block,
            each,
        }
    }

    /// Runs `body` in a turn with a deadline, as a worker runs it: a task of a
    /// `LocalSet`.
    fn run<T: 'static>(
        &self,
        body: impl for<'r> AsyncFnOnce(Task<'r>) -> Result<T, Failure<'r>> + 'static,
    ) -> T {
        let runtime = Runtime::builder(self.program.descs().clone(), self.program.clone()).build();
        let turn = runtime
            .turn(TurnKind::Test)
            .timeout(Duration::from_secs(3_600))
            .run([], async move |task: Task<'_>, []| body(task).await);
        let timers = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("a runtime");
        let ended = tokio::task::LocalSet::new().block_on(&timers, async {
            tokio::task::spawn_local(turn).await.expect("no panic")
        });
        match ended {
            TurnEnd::Value(v) => v,
            other => panic!("the turn has not succeeded: {}", ending(&other)),
        }
    }
}

fn ending<T>(end: &TurnEnd<T>) -> String {
    match end {
        TurnEnd::Value(_) => "it has".to_owned(),
        TurnEnd::Failed(failure) => format!("{failure:?}"),
        TurnEnd::Abandoned => "it was dropped".to_owned(),
    }
}

fn int(n: u64) -> Value<'static> {
    Value::Scalar(Scalar::Int(n as i64))
}

/// Sends the numbers below this one.
struct Counts(u64);

impl Producer for Counts {
    fn run<'r>(self: Box<Self>, task: Task<'r>, out: Sender<'r>) -> HeldFuture<'r, ()>
    where
        Self: 'r,
    {
        Box::pin(async move {
            for n in 0..self.0 {
                out.send(&task, int(n)).await?;
            }
            Ok(())
        })
    }
}

/// Has the numbers below this one.
struct Ready(std::ops::Range<u64>);

impl Source for Ready {
    fn poll_next<'r>(&mut self, _: &Task<'r>, _: &mut Context<'_>) -> Poll<Read<'r>>
    where
        Self: 'r,
    {
        Poll::Ready(Ok(self.0.next().map(int)))
    }
}

/// Reads all of `stream`, which has `n` items.
async fn read_all<'r>(task: &Task<'r>, stream: Owned<'r>, n: u64) -> Result<Duration, Failure<'r>> {
    let mut reader = Reader::open(stream);
    let begun = Instant::now();
    let mut read = 0;
    while let Some(item) = reader.read(task).await? {
        black_box(item);
        read += 1;
    }
    assert_eq!(read, n);
    Ok(begun.elapsed())
}

/// Sends `n`, and then what is left of `left`: a loop of a program.
fn send_from<'r>(
    cx: &mut NativeCx<'_, 'r>,
    sink: Owned<'r>,
    mut n: u64,
    end: u64,
    waited: Option<Called<'r>>,
) -> Status {
    let mut called = waited;
    loop {
        match called.take() {
            None => {}
            Some(Called::Done(_)) => n += 1,
            Some(Called::Failed(failure)) => return cx.fail(failure),
            Some(Called::Waiting(call)) => {
                return cx.wait(Box::pin(async move {
                    let resumed = call.wait().await;
                    Completion::Finish(Box::new(move |cx, _: &mut Results<'_, '_>| {
                        let called = cx.resume(resumed);
                        send_from(cx, sink, n, end, Some(called))
                    }))
                }));
            }
        }
        if n == end {
            return Status::Done;
        }
        let ints = [Ret::Value(TyRef::of(DescId::INT))];
        let item = int(n);
        let args = [CallArg::owned(&sink), CallArg::value(&item)];
        let call = cx.call_native_with::<natives::SendItem>(&args, CallTypes::new(&ints));
        called = Some(call.expect("arguments that fit"));
    }
}

fn call<'r, N: Native>(
    task: &Task<'r>,
    args: &[CallArg<'_, 'r>],
    ty: DescId,
) -> Result<Owned<'r>, Failure<'r>> {
    let ints = [Ret::Value(TyRef::of(DescId::INT)); 2];
    let types = CallTypes::new(&ints).with_result(ty);
    match task.with_cx(|cx| cx.call_native_with::<N>(args, types)) {
        Ok(Called::Done(Value::Obj(stream))) => Ok(stream),
        Ok(Called::Failed(failure)) => Err(failure),
        _ => panic!("the native makes no stream"),
    }
}

fn items(c: &mut Criterion) {
    let image = Image::new();
    let mut group = c.benchmark_group("stream");
    group.throughput(Throughput::Elements(1));
    let stream = image.stream;
    group.bench_function("item", |b| {
        b.iter_custom(|n| {
            image.run(async move |task| {
                let made = task.with_cx(|cx| from_producer(cx, &cx.descs()[stream], Counts(n)));
                read_all(&task, made.map_err(Failure::Fault)?, n).await
            })
        });
    });
    group.bench_function("source", |b| {
        b.iter_custom(|n| {
            image.run(async move |task| {
                let made = task.with_cx(|cx| from_source(cx, &cx.descs()[stream], Ready(0..n)));
                read_all(&task, made.map_err(Failure::Fault)?, n).await
            })
        });
    });
    let (program, each) = (image.program.clone(), image.each);
    let same = program.function(|_, given, out| {
        out.put_int(given.int(0)).unwrap();
        Status::Done
    });
    group.bench_function("map", |b| {
        b.iter_custom(|n| {
            let program = program.clone();
            image.run(async move |task| {
                let made = task.with_cx(|cx| from_producer(cx, &cx.descs()[stream], Counts(n)));
                let made = made.map_err(Failure::Fault)?;
                let f = task.with_cx(|cx| program.value(cx, each, same));
                let args = [CallArg::owned(&made), CallArg::owned(&f)];
                let mapped = call::<natives::Map>(&task, &args, stream)?;
                read_all(&task, mapped, n).await
            })
        });
    });
    let block = image.block;
    group.bench_function("natives", |b| {
        b.iter_custom(|n| {
            let program = program.clone();
            let sends = program.function(move |cx, given, _| {
                let [Value::Obj(sink)] = &given.args[..] else {
                    panic!("the block is given its sink");
                };
                send_from(cx, sink.clone(), 0, n, None)
            });
            image.run(async move |task| {
                let f = task.with_cx(|cx| program.value(cx, block, sends));
                let made = call::<natives::Make>(&task, &[CallArg::owned(&f)], stream)?;
                let mut reader = Reader::open(made);
                let begun = Instant::now();
                let mut read = 0;
                loop {
                    match task.with_cx(|cx| reader.next(cx)) {
                        Next::Item(item) => {
                            black_box(item);
                            read += 1;
                        }
                        Next::End => break,
                        Next::Failed(failure) => return Err(failure),
                        Next::Wait(wait) => {
                            if let Completion::Failed(failure) = task.wait(wait).await {
                                return Err(failure);
                            }
                        }
                    }
                }
                assert_eq!(read, n);
                Ok(begun.elapsed())
            })
        });
    });
    group.finish();
}

fn main() {
    let mut criterion = Criterion::default()
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(1))
        .configure_from_args();
    items(&mut criterion);
    criterion.final_summary();
}
