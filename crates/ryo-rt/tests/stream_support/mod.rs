//! What the tests of streams share: an image, blocks written as async
//! functions, and turns that are looked at when they are over.
//!
//! A block is code of a [`Program`]. Each of its waits is one of the task, made
//! when it is awaited, so a signal ends that wait and the block goes on from
//! there: that is how these blocks have deferred code. The first wait of each
//! is one that this module makes for itself and that is over at once.

// Compiled into each `stream_*` test binary, and each uses only some of it.
#![allow(dead_code)]

use std::cell::RefCell;
use std::future::{Future, poll_fn, ready};
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::task::{Context, Poll};

use ryo_rt::abi::{
    Args, CallArg, CallTypes, Called, Completion, Failure, FaultKind, HeldFuture, Item, Native,
    NativeCx, NativeSig, NewObj, Owned, Param, ResultShape, Results, SignalKind, Status, Val,
    Value,
};
use ryo_rt::coll::list_get;
use ryo_rt::desc::{DescBuilder, DescId, DescTable, FieldDecl, Kind, OpaqueClass, Ret, TyRef};
use ryo_rt::layout::Scalar;
use ryo_rt::stream::{
    Next, Producer, Read, Reader, Sender, Source, from_producer, from_source, natives,
};
use ryo_rt::task::testing::{Given, Orders, Program, Sim, SimBuilder, every_order};
use ryo_rt::task::{LoggedFailure, Recorder, Task, TurnEnd, TurnKind, parallel};

use crate::task_support::{ms, nothing_is_left};

/// The types of the image.
#[derive(Clone, Copy, Debug)]
pub struct Ids {
    /// `stream<int>`, `stream<int?>` and `stream<str>`.
    pub ints: DescId,
    pub maybes: DescId,
    pub texts: DescId,
    /// `stream<stream<int>>`, whose items cannot leave their region.
    pub streams: DescId,
    pub sink: DescId,
    /// `(Sink<int>) -> void`, capturing nothing, a stream or a sink.
    pub block: DescId,
    pub block_over: DescId,
    pub block_with_sink: DescId,
    /// `(int) -> int`, `(int) -> bool`.
    pub each: DescId,
    pub test: DescId,
    /// `(str) -> str`, `(str) -> bool`.
    pub each_text: DescId,
    pub test_text: DescId,
    /// `() -> void`, capturing nothing, a stream or a sink.
    pub unit: DescId,
    pub unit_over: DescId,
    pub unit_over_texts: DescId,
    pub unit_with_sink: DescId,
    /// `[int]`.
    pub list: DescId,
    /// `[str]`.
    pub text_list: DescId,
    /// The error `Bad`, with an `int`.
    pub bad: DescId,
}

/// The types of these tests, and what `more` adds.
pub fn table<T>(more: impl FnOnce(&mut DescBuilder, &Ids) -> T) -> (DescTable, Ids, T) {
    let mut b = DescTable::builder();
    let int = TyRef::of(DescId::INT);
    let ints = b.add("stream<int>", Kind::Stream { item: int });
    let item = TyRef::nullable(DescId::INT);
    let maybes = b.add("stream<int?>", Kind::Stream { item });
    let item = TyRef::of(DescId::STR);
    let texts = b.add("stream<str>", Kind::Stream { item });
    let item = TyRef::of(ints);
    let streams = b.add("stream<stream<int>>", Kind::Stream { item });
    let class = OpaqueClass::Handle;
    let sink = b.add("Sink", Kind::Opaque { class });
    let mut closure = |name: &str, params: &[TyRef], result: Ret, captured: &[TyRef]| {
        let params = params.into();
        let function = b.add(name, Kind::Function { params, result });
        let captures = captured.iter().map(|t| FieldDecl::new("c", *t)).collect();
        b.add(name, Kind::Closure { function, captures })
    };
    let out = [TyRef::of(sink)];
    let block = closure("block", &out, Ret::Void, &[]);
    let block_over = closure("block over a stream", &out, Ret::Void, &[TyRef::of(ints)]);
    let block_with_sink = closure("block with a sink", &out, Ret::Void, &out);
    let each = closure("each", &[int], Ret::Value(int), &[]);
    let test = closure("test", &[int], Ret::Value(TyRef::of(DescId::BOOL)), &[]);
    let text = TyRef::of(DescId::STR);
    let each_text = closure("each text", &[text], Ret::Value(text), &[]);
    let holds = Ret::Value(TyRef::of(DescId::BOOL));
    let test_text = closure("test of a text", &[text], holds, &[]);
    let unit = closure("unit", &[], Ret::Void, &[]);
    let unit_over = closure("unit over a stream", &[], Ret::Void, &[TyRef::of(ints)]);
    let of_texts = [TyRef::of(texts)];
    let unit_over_texts = closure("unit over texts", &[], Ret::Void, &of_texts);
    let unit_with_sink = closure("unit with a sink", &[], Ret::Void, &out);
    let list = b.add("[int]", Kind::List { elem: int });
    let text_list = b.add("[str]", Kind::List { elem: text });
    let error = Kind::Error {
        status: 400,
        fields: Box::new([FieldDecl::new("code", int)]),
        default_message: "".into(),
    };
    let bad = b.add("Bad", error);
    let ids = Ids {
        ints,
        maybes,
        texts,
        streams,
        sink,
        block,
        block_over,
        block_with_sink,
        each,
        test,
        each_text,
        test_text,
        unit,
        unit_over,
        unit_over_texts,
        unit_with_sink,
        list,
        text_list,
        bad,
    };
    let more = more(&mut b, &ids);
    (b.build().unwrap(), ids, more)
}

/// How a block of a test ends.
pub type Body<'r> = Pin<Box<dyn Future<Output = Result<(), Failure<'r>>> + 'r>>;

/// The lines that a test and the recorder write down, in their order.
#[derive(Clone, Default)]
pub struct Lines(Rc<RefCell<Vec<String>>>);

impl Lines {
    pub fn say(&self, line: impl Into<String>) {
        self.0.borrow_mut().push(line.into());
    }

    pub fn all(&self) -> Vec<String> {
        self.0.borrow().clone()
    }

    pub fn take(&self) -> Vec<String> {
        self.0.take()
    }
}

impl Recorder for Lines {
    fn failure_logged(&self, failure: &LoggedFailure<'_>) {
        self.say(format!("logged {failure}"));
    }
}

/// The image, its code, and what was written down.
///
/// The code of a program may capture a clone: that names the program, and only
/// what [`World::new`] gave keeps it. So a program never keeps itself, which
/// would be a leak.
pub struct World {
    kept: Option<Rc<Program>>,
    program: Weak<Program>,
    pub ids: Ids,
    pub lines: Lines,
}

impl Clone for World {
    fn clone(&self) -> World {
        World {
            kept: None,
            program: self.program.clone(),
            ids: self.ids,
            lines: self.lines.clone(),
        }
    }
}

impl World {
    pub fn new() -> World {
        World::with(|_, _| ()).0
    }

    /// One whose image has more types.
    pub fn with<T>(more: impl FnOnce(&mut DescBuilder, &Ids) -> T) -> (World, T) {
        let (descs, ids, more) = table(more);
        let program = Rc::new(Program::new(Arc::new(descs)));
        let w = World {
            program: Rc::downgrade(&program),
            kept: Some(program),
            ids,
            lines: Lines::default(),
        };
        (w, more)
    }

    pub fn program(&self) -> Rc<Program> {
        self.program.upgrade().expect("the first world is alive")
    }

    pub fn say(&self, line: impl Into<String>) {
        self.lines.say(line);
    }

    pub fn builder(&self) -> SimBuilder {
        let lines = Rc::new(self.lines.clone());
        Sim::of_program(self.program()).runtime(|r| r.recorder(lines))
    }

    pub fn sim(&self) -> Sim {
        self.builder().build()
    }

    pub fn sim_with(&self, orders: &Orders) -> Sim {
        self.builder().orders(orders).build()
    }

    /// Runs `body` in a turn of its own executor, and gives how that ends.
    /// Nothing may be left of it: see [`World::turn`].
    pub fn run<T>(
        &self,
        body: impl for<'r> AsyncFnOnce(&Task<'r>) -> Result<T, Failure<'r>>,
    ) -> TurnEnd<T> {
        self.turn(&self.sim(), body)
    }

    /// [`World::run`] for a body that succeeds.
    pub fn done<T>(
        &self,
        body: impl for<'r> AsyncFnOnce(&Task<'r>) -> Result<T, Failure<'r>>,
    ) -> T {
        match self.run(body) {
            TurnEnd::Value(v) => v,
            TurnEnd::Failed(failure) => panic!("the turn fails: {failure:?}"),
            TurnEnd::Abandoned => panic!("the turn is dropped"),
        }
    }

    /// Runs `body` in a turn of `sim`. When it has ended, and the producers
    /// with it, every count is given back and every handle is closed, unless
    /// the turn was dropped; and no task and no timer is left after the turn.
    pub fn turn<T>(
        &self,
        sim: &Sim,
        body: impl for<'r> AsyncFnOnce(&Task<'r>) -> Result<T, Failure<'r>>,
    ) -> TurnEnd<T> {
        let turn = sim
            .runtime()
            .turn(TurnKind::Test)
            .run([], async |task: Task<'_>, []| {
                let before = held(&task);
                let ended = body(&task).await;
                // Producers that were cancelled end beside this.
                settle(&task).await;
                if let Err(Failure::Error(e)) = &ended {
                    assert_eq!(e.val().desc().name(), "Bad");
                    let (live, handles) = held(&task);
                    assert_eq!((live - 1, handles), before, "a count is leaked");
                } else {
                    assert_eq!(held(&task), before, "a count is leaked");
                }
                ended
            });
        let end = sim.block_on(turn);
        nothing_is_left(sim);
        end
    }

    /// Adds a block, or another function without a result.
    pub fn code(&self, f: impl for<'r> Fn(Task<'r>, Given<'r>) -> Body<'r> + 'static) -> u32 {
        self.program().function(move |cx, given, _| {
            let task = cx.task().expect("a task calls it").clone();
            // Made before the wait of the frame, so it is the innermost one.
            let first = task.wait(Box::pin(ready(Completion::Ready(Value::Void))));
            let body = f(task, given);
            cx.wait(Box::pin(async move {
                if let Completion::Failed(failure) = first.await {
                    return Completion::Failed(failure);
                }
                match body.await {
                    Ok(()) => Completion::Ready(Value::Void),
                    Err(failure) => Completion::Failed(failure),
                }
            }))
        })
    }

    /// Adds an `(int) -> int`.
    pub fn each(&self, f: impl Fn(i64) -> i64 + 'static) -> u32 {
        self.program().function(move |_, given, out| {
            out.put_int(f(given.int(0))).unwrap();
            Status::Done
        })
    }

    /// Adds an `(int) -> bool`.
    pub fn test(&self, f: impl Fn(i64) -> bool + 'static) -> u32 {
        self.program().function(move |_, given, out| {
            out.put_value(Value::Scalar(Scalar::Bool(f(given.int(0)))))
                .unwrap();
            Status::Done
        })
    }

    /// A block that sends the numbers `items` and says which it has sent.
    pub fn sends<I>(&self, name: &'static str, items: I) -> u32
    where
        I: IntoIterator<Item = i64, IntoIter: Clone + 'static>,
    {
        let items = items.into_iter();
        let w = self.clone();
        self.code(move |task, given| {
            let (w, items) = (w.clone(), items.clone());
            Box::pin(async move {
                let out = sink_of(&given);
                for n in items {
                    let sent = send(&task, &out, number(n)).await;
                    if let Err(failure) = sent {
                        w.say(format!("{name}: {n} fails, {}", shown(&failure)));
                        return Err(failure);
                    }
                    w.say(format!("{name}: {n} is sent"));
                }
                w.say(format!("{name}: over"));
                Ok(())
            })
        })
    }

    pub fn closure<'r>(
        &self,
        task: &Task<'r>,
        ty: DescId,
        function: u32,
        captured: Vec<Owned<'r>>,
    ) -> Owned<'r> {
        task.with_cx(|cx| self.program().capturing(cx, ty, function, captured))
    }

    /// `stream(int) { … }` with the block `function`.
    pub fn stream<'r>(&self, task: &Task<'r>, function: u32) -> Owned<'r> {
        let block = self.closure(task, self.ids.block, function, vec![]);
        self.stream_of(task, &block)
    }

    pub fn stream_of<'r>(&self, task: &Task<'r>, block: &Owned<'r>) -> Owned<'r> {
        made(op::<natives::Make>(
            task,
            &[CallArg::owned(block)],
            self.ids.ints,
        ))
        .unwrap()
    }

    /// A `stream<int>` over the source `of`.
    pub fn source<'r>(&self, task: &Task<'r>, of: impl Source + 'r) -> Owned<'r> {
        let ty = self.ids.ints;
        task.with_cx(|cx| from_source(cx, &cx.descs()[ty], of))
            .unwrap()
    }

    pub fn map<'r>(
        &self,
        task: &Task<'r>,
        s: &Owned<'r>,
        function: u32,
    ) -> Result<Owned<'r>, Failure<'r>> {
        let f = self.closure(task, self.ids.each, function, vec![]);
        let args = [CallArg::owned(s), CallArg::owned(&f)];
        made(op::<natives::Map>(task, &args, self.ids.ints))
    }

    pub fn filter<'r>(
        &self,
        task: &Task<'r>,
        s: &Owned<'r>,
        function: u32,
    ) -> Result<Owned<'r>, Failure<'r>> {
        let f = self.closure(task, self.ids.test, function, vec![]);
        let args = [CallArg::owned(s), CallArg::owned(&f)];
        made(op::<natives::Filter>(task, &args, self.ids.ints))
    }

    pub fn take<'r>(
        &self,
        task: &Task<'r>,
        s: &Owned<'r>,
        n: i64,
    ) -> Result<Owned<'r>, Failure<'r>> {
        let n = number(n);
        let args = [CallArg::owned(s), CallArg::value(&n)];
        made(op::<natives::Take>(task, &args, self.ids.ints))
    }

    pub fn merge<'r>(
        &self,
        task: &Task<'r>,
        a: &Owned<'r>,
        b: &Owned<'r>,
    ) -> Result<Owned<'r>, Failure<'r>> {
        let args = [CallArg::owned(a), CallArg::owned(b)];
        made(op::<natives::Merge>(task, &args, self.ids.ints))
    }

    /// `merge` of two `stream<str>`.
    pub fn merge_texts<'r>(&self, task: &Task<'r>, a: &Owned<'r>, b: &Owned<'r>) -> Owned<'r> {
        let args = [CallArg::owned(a), CallArg::owned(b)];
        made(op::<natives::Merge>(task, &args, self.ids.texts)).unwrap()
    }

    /// `stream(str) { … }` with the block `function`.
    pub fn texts<'r>(&self, task: &Task<'r>, function: u32) -> Owned<'r> {
        let block = self.closure(task, self.ids.block, function, vec![]);
        made(op::<natives::Make>(
            task,
            &[CallArg::owned(&block)],
            self.ids.texts,
        ))
        .unwrap()
    }

    /// `s.collect()`.
    pub async fn collect<'r>(
        &self,
        task: &Task<'r>,
        s: &Owned<'r>,
    ) -> Result<Vec<i64>, Failure<'r>> {
        let called = op::<natives::Collect>(task, &[CallArg::owned(s)], self.ids.list);
        let Value::Obj(list) = finish(task, called).await? else {
            panic!("`collect` gives a list");
        };
        Ok(numbers(&list))
    }

    /// The error `Bad`.
    pub fn bad<'r>(&self, task: &Task<'r>) -> Failure<'r> {
        task.with_cx(|cx| {
            let desc = &cx.descs()[self.ids.bad];
            let mut error = NewObj::fields(cx, desc).unwrap();
            error.set_scalar(0, Scalar::Int(1)).unwrap();
            Failure::Error(error.finish().unwrap())
        })
    }
}

/// The objects that are alive, and the handles that are open.
pub fn held(task: &Task<'_>) -> (u64, usize) {
    let stats = task.region().stats();
    (stats.live(), stats.handles)
}

/// Lets time pass until no task runs but `task`: whatever was cancelled ends
/// meanwhile.
pub async fn settle(task: &Task<'_>) {
    for _ in 0..1_000 {
        if task.runtime().live_tasks() == 1 {
            return;
        }
        // No wait of the task, so it takes no signal from the test.
        task.sleep(ms(1)).await;
    }
    panic!("a producer does not end");
}

/// Waits for `time` milliseconds, or until a signal ends the wait.
pub async fn nap<'r>(task: &Task<'r>, time: u64) -> Result<(), Failure<'r>> {
    let nap = task.sleep(ms(time));
    task.wait_held(Box::pin(async move {
        nap.await;
        Ok(())
    }))
    .await
}

pub fn number(n: i64) -> Value<'static> {
    Value::Scalar(Scalar::Int(n))
}

pub fn text<'r>(task: &Task<'r>, s: &str) -> Value<'r> {
    task.with_cx(|cx| {
        let desc = &cx.descs()[DescId::STR];
        Value::Obj(NewObj::byte_string(cx, desc, s.as_bytes()).unwrap())
    })
}

/// The elements of a `[int]`.
pub fn numbers(list: &Owned<'_>) -> Vec<i64> {
    (0..)
        .map_while(|i| list_get(list.val(), i).ok())
        .map(|item| match item {
            Item::Scalar(Scalar::Int(n)) => n,
            other => panic!("{other:?}"),
        })
        .collect()
}

/// A failure in short: `Bad`, `Cancel` or the name of a fault.
pub fn shown(failure: &Failure<'_>) -> String {
    match failure {
        Failure::Error(e) => e.val().desc().name().to_owned(),
        Failure::Fault(fault) => fault.kind.name().to_owned(),
        Failure::Signal(kind) => format!("{kind:?}"),
    }
}

/// What a read gives, in short: a number, `null`, `end` or the failure.
pub fn seen(read: &Result<Option<Value<'_>>, Failure<'_>>) -> String {
    match read {
        Ok(Some(Value::Scalar(Scalar::Int(n)))) => n.to_string(),
        Ok(Some(Value::Null)) => "null".to_owned(),
        Ok(Some(Value::Obj(o))) => o.val().str().unwrap().to_owned(),
        Ok(Some(other)) => panic!("{other:?}"),
        Ok(None) => "end".to_owned(),
        Err(failure) => shown(failure),
    }
}

pub fn kind_of(failure: &Failure<'_>) -> FaultKind {
    match failure {
        Failure::Fault(fault) => fault.kind,
        other => panic!("{other:?}"),
    }
}

// ── Natives ────────────────────────────────────────────────────────────────

/// Calls a native of streams whose result is of the type `ty`.
pub fn op<'r, N: Native>(task: &Task<'r>, args: &[CallArg<'_, 'r>], ty: DescId) -> Called<'r> {
    let ints = [Ret::Value(TyRef::of(DescId::INT)); 2];
    let types = CallTypes::new(&ints).with_result(ty);
    task.with_cx(|cx| {
        cx.call_native_with::<N>(args, types)
            .expect("arguments that fit")
    })
}

pub fn made<'r>(called: Called<'r>) -> Result<Owned<'r>, Failure<'r>> {
    match called {
        Called::Done(Value::Obj(made)) => Ok(made),
        Called::Failed(failure) => Err(failure),
        other => panic!("no native that makes a stream waits: {other:?}"),
    }
}

/// Ends a call that may wait, as a back end does: its wait is one of the task,
/// and the task unwinds if the call fails with a signal.
pub async fn finish<'r>(task: &Task<'r>, mut called: Called<'r>) -> Result<Value<'r>, Failure<'r>> {
    loop {
        match called {
            Called::Done(v) => return Ok(v),
            Called::Failed(failure) => {
                if let Failure::Signal(kind) = failure {
                    task.signals().begin_unwinding(kind);
                }
                return Err(failure);
            }
            Called::Waiting(call) => {
                let resumed = task.wait_held(Box::pin(async { Ok(call.wait().await) }));
                let resumed = resumed.await?;
                called = task.with_cx(|cx| cx.resume(resumed));
            }
        }
    }
}

/// Runs two functions without parameters at the same time.
#[derive(Debug)]
struct Beside;

impl Native for Beside {
    const SIG: NativeSig<'static> =
        NativeSig::new(&[Param::block(), Param::block()], ResultShape::Void);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let branches = vec![args.own(0).unwrap(), args.own(1).unwrap()];
        parallel(cx, out, branches, |_, _, _| Status::Done)
    }
}

/// `parallel` with the branches `a` and `b`.
pub async fn beside<'r>(task: &Task<'r>, a: &Owned<'r>, b: &Owned<'r>) -> Result<(), Failure<'r>> {
    let args = [CallArg::owned(a), CallArg::owned(b)];
    let called = task.with_cx(|cx| cx.call_native::<Beside>(&args, None).unwrap());
    finish(task, called).await.map(|_| ())
}

/// The sink that a block was given.
pub fn sink_of<'r>(given: &Given<'r>) -> Owned<'r> {
    match &given.args[..] {
        [Value::Obj(sink)] => sink.clone(),
        other => panic!("{other:?}"),
    }
}

/// `out.send(item)`, in a block, for an `int` or `null`.
pub async fn send<'r>(
    task: &Task<'r>,
    out: &Owned<'r>,
    item: Value<'r>,
) -> Result<(), Failure<'r>> {
    let of = match item {
        Value::Obj(_) => [Ret::Value(TyRef::of(DescId::STR))],
        _ => [Ret::Value(TyRef::nullable(DescId::INT))],
    };
    let args = [CallArg::owned(out), CallArg::value(&item)];
    let called = task.with_cx(|cx| {
        cx.call_native_with::<natives::SendItem>(&args, CallTypes::new(&of))
            .expect("arguments that fit")
    });
    finish(task, called).await.map(|_| ())
}

// ── Reading ────────────────────────────────────────────────────────────────

/// One read as the loop of a back end does it, by [`Reader::next`].
pub async fn next<'r>(
    task: &Task<'r>,
    reader: &mut Reader<'r>,
) -> Result<Option<Value<'r>>, Failure<'r>> {
    loop {
        match task.with_cx(|cx| reader.next(cx)) {
            Next::Item(item) => return Ok(Some(item)),
            Next::End => return Ok(None),
            Next::Failed(failure) => return Err(failure),
            Next::Wait(wait) => match task.wait(wait).await {
                Completion::Ready(Value::Void) => {}
                Completion::Failed(failure) => return Err(failure),
                other => panic!("a wait of a reader yields {other:?}"),
            },
        }
    }
}

/// Asks once, and goes on without waiting for the item.
pub async fn poll_once<'r>(task: &Task<'r>, reader: &mut Reader<'r>) {
    poll_fn(|cx| {
        assert!(reader.poll_next(task, cx).is_pending());
        Poll::Ready(())
    })
    .await;
}

/// Reads to the end, and gives all that was read, the ending last.
pub async fn read_all<'r>(task: &Task<'r>, stream: Owned<'r>) -> Vec<String> {
    let mut reader = Reader::open(stream);
    let mut all = Vec::new();
    loop {
        let read = next(task, &mut reader).await;
        all.push(seen(&read));
        if !matches!(read, Ok(Some(_))) {
            return all;
        }
    }
}

// ── Producers in Rust ──────────────────────────────────────────────────────

type Code<'p> = dyn for<'r> FnOnce(Task<'r>, Sender<'r>) -> HeldFuture<'r, ()> + 'p;

/// A producer whose code is a function.
pub struct Does(Box<Code<'static>>);

impl Does {
    pub fn new(
        f: impl for<'r> FnOnce(Task<'r>, Sender<'r>) -> HeldFuture<'r, ()> + 'static,
    ) -> Does {
        Does(Box::new(f))
    }
}

impl Producer for Does {
    fn run<'r>(self: Box<Self>, task: Task<'r>, out: Sender<'r>) -> HeldFuture<'r, ()>
    where
        Self: 'r,
    {
        (self.0)(task, out)
    }
}

/// A `stream<int>` whose items the function `f` sends.
pub fn rust_stream<'r>(
    w: &World,
    task: &Task<'r>,
    f: impl for<'x> FnOnce(Task<'x>, Sender<'x>) -> HeldFuture<'x, ()> + 'static,
) -> Owned<'r> {
    let ty = w.ids.ints;
    task.with_cx(|cx| from_producer(cx, &cx.descs()[ty], Does::new(f)))
        .unwrap()
}

// ── Sources ────────────────────────────────────────────────────────────────

/// A source that always has the next number, from this one on.
pub struct Counts(pub i64);

impl Source for Counts {
    fn poll_next<'r>(&mut self, _: &Task<'r>, _: &mut Context<'_>) -> Poll<Read<'r>>
    where
        Self: 'r,
    {
        self.0 += 1;
        Poll::Ready(Ok(Some(number(self.0 - 1))))
    }
}

/// A source without items.
pub struct Ends;

impl Source for Ends {
    fn poll_next<'r>(&mut self, _: &Task<'r>, _: &mut Context<'_>) -> Poll<Read<'r>>
    where
        Self: 'r,
    {
        Poll::Ready(Ok(None))
    }
}

/// Something to look at when a value is dropped.
pub struct Told(pub Lines, pub &'static str);

impl Drop for Told {
    fn drop(&mut self) {
        self.0.say(format!("{} is dropped", self.1));
    }
}

pub fn is_stream(v: Val<'_>) -> bool {
    matches!(v.desc().kind(), Kind::Stream { .. })
}

pub const CANCEL: SignalKind = SignalKind::Cancel;

/// [`every_order`], and under Miri only a few of them, which prove nothing about
/// the others. Says whether it was every one.
pub fn orders(bound: usize, mut test: impl FnMut(&Orders)) -> bool {
    if !cfg!(miri) {
        every_order(bound, test);
        return true;
    }
    let first = Orders::first();
    test(&first);
    // There is a choice only where two or more are ready. So this lets the second
    // of them go first, at the beginning, in the middle and at the end.
    let choices = first.taken().len();
    for at in [0, choices / 2, choices.saturating_sub(1)] {
        if at < choices {
            let mut list = vec![0; at];
            list.push(1);
            test(&Orders::given(list));
        }
    }
    false
}
