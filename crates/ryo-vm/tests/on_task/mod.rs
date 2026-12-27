//! What tests of the back end share: it turns LIR text into a loaded program
//! and lets turns of an executor enter it.
//!
//! A [`World`] has a program whose function `it` takes the environment of
//! `$gives_int` or of `$gives_none`: that is how a turn enters it. After each
//! run it holds to account what the code has waited for: see [`World::end`].

#![allow(dead_code, reason = "each program of tests uses a part")]

mod effects;
mod natives;

use std::cell::{Cell, RefCell};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::task::{Context, Poll};
use std::time::Duration;

use ryo_ir::image::{ConstValue, Constant, Image, ImageBuilder};
use ryo_ir::lir::abi::Pass;
use ryo_ir::lir::frame::FrameSite;
use ryo_ir::lir::func::{Param, Signature};
use ryo_ir::lir::id::{ConstId, FuncId, LetId, TypeId};
use ryo_ir::lir::inst::Inst;
use ryo_ir::lir::rules::Env;
use ryo_ir::lir::ty::{Kind, OpaqueClass, Repr, Ret, TyRef, TypeTable};
use ryo_ir::text::assemble;
use ryo_rt::abi::{Failure, Fault, Value};
use ryo_rt::atom::{self, Atoms};
use ryo_rt::layout::Scalar;
use ryo_rt::task::testing::{Orders, Sim};
use ryo_rt::task::{
    LoggedFailure, Recorder, RuntimeBuilder, Task, Turn, TurnEnd, TurnFailure, TurnKind,
};
use ryo_rt::text::literal::Patterns;
use ryo_vm::backend::{Listener, Loaded, Vm, testing};
use ryo_vm::interp::testing::{OpaqueType, patterns};
use ryo_vm::interp::{At, Frozen, Trace};
use ryo_vm::native::Record;

use crate::interp_cases::Kit;

pub use effects::{MarkEnd, Seen};
pub use natives::{RECORDS, Says, declare, of_turns};
#[allow(unused_imports, reason = "as above")]
pub(crate) use natives::{native, stack_of};

pub const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Begins a program. It can name every native of `natives`, two function types
/// (`$gives_int`, `$gives_none`) with an empty environment for each, and three
/// durations (`$ms1`, `$ms10`, `$ms100`).
pub fn kit(name: &str) -> Kit {
    let mut kit = Kit::new(name);
    kit.function("gives_int", Ret::Value(TyRef::of(TypeId::INT)));
    kit.function("gives_none", Ret::Void);
    for (name, n) in [("ms1", 1), ("ms10", 10), ("ms100", 100)] {
        kit.constant(name, TypeId::DURATION, ConstValue::Duration(n * 1_000));
    }
    declare(&mut kit);
    kit
}

/// Adds the function `it`, which gives an `int` or nothing: its registers but
/// for the first one, and its blocks.
pub fn begin(kit: &mut Kit, result: &str, registers: &str, blocks: &str) {
    let of = match result {
        "" => "gives_none",
        _ => "gives_int",
    };
    kit.code(&format!(
        "fn $it lambda @1:0 suspending (${of}.env borrow) -> ({result})
         r0: ref ${of}.env
         {registers}
         {blocks}"
    ));
}

/// What a test wants of a turn.
#[derive(Clone, Default)]
pub struct Setup {
    pub timeout: Option<Duration>,
    /// If there is a transaction: how its savepoints go.
    pub marks: Option<Vec<MarkEnd>>,
    /// How deep the task is when the call begins.
    pub frames: u64,
}

/// The outcome of a turn, as text.
#[derive(Clone, PartialEq, Debug)]
pub struct Out {
    /// Its value or its failure.
    pub end: String,
    /// What the program has said.
    pub said: Vec<String>,
    /// The failures that the code gave to the log.
    pub logged: Vec<String>,
    /// All that the runtime has logged, without places.
    pub recorded: Vec<String>,
    /// Those that a chain ended with, each with its trace: where it began, and
    /// then the calls, `function:line:column`.
    pub traces: Vec<String>,
}

/// The waits of a turn, as the code sees them.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Waits {
    /// Futures of instructions.
    pub futures: u32,
    /// Those of them for the branches of a `parallel`.
    pub groups: u32,
    /// Yields of checks.
    pub yields: u32,
}

/// `futures`, of which none is of a `parallel`, and `yields`.
pub fn waits(futures: u32, yields: u32) -> Waits {
    Waits {
        futures,
        groups: 0,
        yields,
    }
}

/// Listens to the back end, and to the runtime.
struct Told {
    image: Arc<Image>,
    waits: Cell<Waits>,
    traces: RefCell<Vec<String>>,
    logged: RefCell<Vec<String>>,
    recorded: RefCell<Vec<String>>,
}

impl Recorder for Told {
    fn failure_logged(&self, failure: &LoggedFailure<'_>) {
        self.recorded.borrow_mut().push(failure.to_string());
    }
}

impl Told {
    fn clear(&self) {
        self.waits.take();
        self.traces.take();
        self.logged.take();
        self.recorded.take();
    }

    fn place(&self, at: &At) -> String {
        let name = self.image.functions()[at.func.index()].name();
        format!("{name}:{}:{}", at.pos.at.line, at.pos.at.column)
    }

    fn show(&self, failure: &Failure<'_>, trace: &Trace) -> String {
        let places: Vec<_> = trace.began.iter().chain(&trace.calls).collect();
        let places: Vec<_> = places.into_iter().map(|at| self.place(at)).collect();
        format!("{} at {}", describe(failure), places.join(", "))
    }
}

impl Listener for Told {
    fn waits(&self, _: &Task<'_>, at: FrameSite) {
        let f = &self.image.functions()[at.func.index()];
        let at = f.site(at.site).expect("a site").at;
        let group = matches!(f.instr(at).expect("its place").inst, Inst::Parallel { .. });
        let mut waits = self.waits.get();
        waits.futures += 1;
        waits.groups += u32::from(group);
        self.waits.set(waits);
    }

    fn yields(&self, _: &Task<'_>, at: FrameSite) {
        let f = &self.image.functions()[at.func.index()];
        let at = f.site(at.site).expect("a site").at;
        let inst = f.instr(at).expect("its place").inst;
        assert!(matches!(inst, Inst::SignalCheck { .. }), "{inst:?} yields");
        let mut waits = self.waits.get();
        waits.yields += 1;
        self.waits.set(waits);
    }

    fn chain_failed(&self, _: &Task<'_>, failure: &Failure<'_>, trace: &Trace) {
        self.traces.borrow_mut().push(self.show(failure, trace));
    }

    fn logged(&self, _: &Task<'_>, failure: &Failure<'_>, trace: &Trace) {
        self.logged.borrow_mut().push(self.show(failure, trace));
    }
}

fn describe(failure: &Failure<'_>) -> String {
    match failure {
        Failure::Error(e) => format!("error {}", e.val().desc().name()),
        Failure::Fault(f) => fault(f),
        Failure::Signal(kind) => format!("signal {kind:?}"),
    }
}

/// The text of a fault only where the kind does not say all.
fn fault(f: &Fault) -> String {
    match f.kind.name() {
        "internal" => format!("fault internal: {}", f.message),
        name => format!("fault {name}"),
    }
}

/// A program that is loaded, and what is told of its turns.
pub struct World {
    pub loaded: Arc<Loaded>,
    pub vm: Rc<Vm>,
    pub says: Says,
    pub effects: Rc<RefCell<Seen>>,
    /// The depth and the number of objects that the last turn has left behind.
    pub left: Rc<Cell<(u64, u64)>>,
    told: Rc<Told>,
    start: ConstId,
    counter: Atoms,
    patterns: Patterns,
}

/// Loads an image, with no `let` set.
pub fn load(image: Image, records: &[&[Record]]) -> Loaded {
    // The one opaque type of these tests.
    let class = OpaqueClass::Function;
    let types = image.types().iter();
    let counter = types.filter(|(_, entry)| entry.kind == Kind::Opaque { class });
    let counter = counter.map(|(ty, _)| OpaqueType {
        ty,
        hooks: &atom::HOOKS,
        constant: |_, _, _| panic!("an atom is no constant"),
    });
    let opaque: Vec<_> = counter.collect();
    testing::load(image, &opaque, records)
}

impl World {
    /// The program of a kit, entered through its function `it`. Its `let`s are
    /// evaluated one after the other, each in a turn of its own.
    pub fn new(kit: Kit) -> World {
        World::with_records(kit, &[&RECORDS, &of_turns()])
    }

    /// The same, with these natives.
    pub fn with_records(kit: Kit, records: &[&[Record]]) -> World {
        let case = kit.finish();
        let entry = &case.image.functions()[case.entry.index()];
        let env = entry.signature().params[0].ty;
        let inits: Vec<_> = case.image.lets().iter().map(|l| l.init).collect();
        let mut image = case.image.into_builder();
        let start = Constant::new(env, ConstValue::Function(case.entry));
        let start = image.add_constant(start);
        let inits: Vec<_> = inits
            .into_iter()
            .map(|init| entrance(&mut image, init, &[]))
            .collect();
        let world = World::linked(image.finish().expect("an image"), start, records);
        for (i, init) in inits.into_iter().enumerate() {
            world.evaluate(LetId(i as u32), init);
        }
        world
    }

    /// The program of an image, entered through a call of `func` with these
    /// constants. Its natives are among `records`; `sleep` is the real one.
    pub fn with_natives(
        image: Image,
        func: FuncId,
        args: &[ConstId],
        records: &[&[Record]],
    ) -> World {
        let mut image = image.into_builder();
        let start = entrance(&mut image, func, args);
        let of_turns = of_turns();
        let sleep = |r: &&Record| r.symbol() != "std_turns_sleep";
        let others = records.iter().copied().flatten().filter(sleep);
        let others: Vec<_> = others.copied().collect();
        World::linked(
            image.finish().expect("an image"),
            start,
            &[&of_turns, &others],
        )
    }

    /// The program of an image, entered through the function value `start`.
    pub fn linked(image: Image, start: ConstId, records: &[&[Record]]) -> World {
        let patterns = patterns(&image);
        let loaded = Arc::new(load(image, records));
        let told = Rc::new(Told {
            image: loaded.image().clone(),
            waits: Cell::default(),
            traces: RefCell::default(),
            logged: RefCell::default(),
            recorded: RefCell::default(),
        });
        World {
            vm: Rc::new(Vm::new(loaded.clone()).with_listener(told.clone())),
            counter: Atoms::new(loaded.descs().clone()),
            loaded,
            says: Says::default(),
            effects: Rc::default(),
            left: Rc::default(),
            told,
            start,
            patterns,
        }
    }

    fn evaluate(&self, id: LetId, init: ConstId) {
        let sim = self.sim();
        let loaded = self.loaded.clone();
        let init = self.function(init);
        let turn = sim.runtime().turn(TurnKind::Test);
        let end = sim.block_on(turn.run([init], async move |task: Task<'_>, [init]| {
            let value = task.call(&init, Vec::new()).await?;
            loaded
                .set_let(id, &value)
                .expect("a value that can be kept");
            Ok(())
        }));
        assert_eq!(end, TurnEnd::Value(()), "a `let` fails");
        self.clear();
    }

    /// The function value that a constant is.
    pub fn function(&self, id: ConstId) -> ryo_rt::abi::Owned<'_> {
        match self.loaded.constant(id) {
            Some(Frozen::Obj(f)) => f.owned(),
            other => panic!("{other:?} is no function value"),
        }
    }

    /// The function value that a turn calls.
    pub fn entry(&self) -> ryo_rt::abi::Owned<'_> {
        self.function(self.start)
    }

    pub fn clear(&self) {
        self.says.0.take();
        self.told.clear();
        self.effects.take();
    }

    pub fn sim(&self) -> Sim {
        self.sim_with(&Orders::first(), |b| b)
    }

    /// An executor whose tasks yield after so many steps.
    pub fn sim_of(&self, budget: u32) -> Sim {
        self.sim_with(&Orders::first(), |b| b.budget(budget))
    }

    pub fn sim_with(
        &self,
        orders: &Orders,
        change: impl FnOnce(RuntimeBuilder) -> RuntimeBuilder,
    ) -> Sim {
        self.clear();
        let services = |b: RuntimeBuilder| {
            b.service(self.says.clone())
                .service(self.counter.clone())
                .service(self.patterns.clone())
                .recorder(self.told.clone())
        };
        Sim::builder(self.loaded.descs().clone(), self.vm.clone())
            .orders(orders)
            .runtime(|b| change(services(b)))
            .build()
    }

    /// A turn that calls `it`.
    pub fn turn<'a>(&'a self, sim: &Sim, setup: &Setup) -> Turn<'a, String> {
        let mut turn = sim.runtime().turn(TurnKind::Test);
        if let Some(t) = setup.timeout {
            turn = turn.timeout(t);
        }
        let (seen, left, ends) = (self.effects.clone(), self.left.clone(), setup.marks.clone());
        let (start, frames) = (self.entry(), setup.frames);
        turn.run([start], async move |task: Task<'_>, [start]| {
            task.words().depth.set(frames);
            let _export = ends.map(|ends| {
                let (marks, export) = effects::Marks::new(&ends, &seen);
                assert!(task.replace_effects(Box::new(marks)).is_ok());
                export
            });
            let ended = task.call(&start, Vec::new()).await;
            let ended = ended.map(|v| show(&v));
            let live = task.region().stats().live();
            left.set((task.words().depth.get(), live));
            ended
        })
    }

    /// Calls `it` in a turn of this executor and waits for the outcome.
    pub fn run(&self, sim: &Sim, setup: &Setup) -> Out {
        let end = sim.block_on(self.turn(sim, setup));
        self.end(sim, end)
    }

    /// What a turn has done that has ended so. All of its tasks and timers are
    /// gone, and the runtime has made a wait of each future of the code, once:
    /// one for each instruction that waits and for each yield, and for a
    /// `parallel` that of the group besides.
    pub fn end(&self, sim: &Sim, end: TurnEnd<String>) -> Out {
        assert_eq!(sim.runtime().live_tasks(), 0, "a task is left");
        assert_eq!(sim.time().timers(), 0, "a timer is left");
        let waits = self.waits();
        let made: u32 = TASKS.iter().map(|task| sim.waits_made(task)).sum();
        assert_eq!(
            made,
            waits.futures + waits.yields + waits.groups,
            "{waits:?}"
        );
        let end = match end {
            TurnEnd::Value(v) => v,
            TurnEnd::Failed(TurnFailure::Error(e)) => format!("error {e}"),
            TurnEnd::Failed(TurnFailure::Fault(f)) => fault(&f),
            TurnEnd::Failed(TurnFailure::Signal(kind)) => format!("signal {kind:?}"),
            TurnEnd::Abandoned => "abandoned".into(),
        };
        Out {
            end,
            said: self.says.0.borrow().clone(),
            logged: self.told.logged.borrow().clone(),
            recorded: self.told.recorded.borrow().clone(),
            traces: self.told.traces.borrow().clone(),
        }
    }

    /// The waits since the last executor was made.
    pub fn waits(&self) -> Waits {
        self.told.waits.get()
    }

    /// `it` in a turn of its own, where nothing happens from outside.
    pub fn undisturbed(&self) -> Out {
        self.run(&self.sim(), &Setup::default())
    }
}

/// Adds a function value without parameters that calls `func` with these
/// constants, and gives what that gives: a turn enters a program through
/// function values only.
fn entrance(image: &mut ImageBuilder, func: FuncId, args: &[ConstId]) -> ConstId {
    let f = image.function(func).expect("a function");
    let (name, sig) = (format!("enter {}", f.name()), f.signature().clone());
    let result = sig.results.first();
    let function = Kind::Function {
        params: [].into(),
        result: result.map_or(Ret::Void, |r| Ret::Value(*r)),
    };
    let function = image.add_type(name.clone(), function);
    let captures = [].into();
    let env = image.add_type(format!("{name}.env"), Kind::Closure { function, captures });
    let env = TyRef::of(env);

    // Behind the environment stand the constants, a count of each that is
    // moved, and the result.
    let mut registers = format!("r0: ref {env}\n");
    let mut lines = String::new();
    let mut given = Vec::new();
    let mut n = 0;
    let mut register = |kind: &str, ty: TyRef, types: &TypeTable| {
        n += 1;
        let kind = match types.repr(ty.ty) {
            Some(Repr::Ref) => kind,
            _ => "",
        };
        registers.push_str(&format!("r{n}: {kind}{ty}\n"));
        format!("r{n}")
    };
    for (arg, param) in args.iter().zip(&sig.params) {
        let r = register("ref ", param.ty, image.types());
        lines.push_str(&format!("{r} = const {arg}\n"));
        let is_object = image.types().repr(param.ty.ty) == Some(Repr::Ref);
        given.push(match param.pass {
            Pass::Move if is_object => {
                let counted = register("own ", param.ty, image.types());
                lines.push_str(&format!("{counted} = retain {r}\n"));
                format!("move {counted}")
            }
            _ => r,
        });
    }
    let call = if sig.suspending { "call_wait" } else { "call" };
    let call = format!("{call} {func}, ({}) @ src0:1:1", given.join(", "));
    let (to, end) = match result {
        Some(ty) => {
            let r = register("own ", *ty, image.types());
            lines.push_str(&format!("{r} = {call}\n"));
            (ty.to_string(), format!("return ({r})"))
        }
        None => {
            lines.push_str(&format!("{call}\n"));
            (String::new(), "return ()".into())
        }
    };
    let results: Vec<_> = result.copied().into_iter().collect();
    let id = image.declare(Signature::suspending([Param::borrowed(env)], results));
    let text = format!(
        "fn {id} \"{name}\" lambda src0:1:0 suspending ({env} borrow) -> ({to})\n\
         {registers}b0:\n{lines}{end}\n"
    );
    let made = assemble(&text, image).unwrap_or_else(|e| panic!("{e}\n{text}"));
    for (id, f) in made {
        image.define(id, f);
    }
    image.add_constant(Constant::new(env, ConstValue::Function(id)))
}

/// How many `parallel`s stand in one another here at most.
pub const NESTED: u32 = 4;
/// How many branches of one make a wait: these are its first ones.
const WAITING: u32 = 3;

/// The names of a turn and of all branches that make a wait here.
static TASKS: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut all = vec!["1".to_owned()];
    let mut outer = 0;
    for _ in 0..NESTED {
        let end = all.len();
        for n in outer..end {
            let inner = (0..WAITING).map(|branch| format!("{}.{branch}", all[n]));
            all.extend(inner.collect::<Vec<_>>());
        }
        outer = end;
    }
    all
});

fn show(v: &Value<'_>) -> String {
    match v {
        Value::Void => "nothing".into(),
        Value::Null => "null".into(),
        Value::Scalar(Scalar::Int(n)) => n.to_string(),
        Value::Scalar(s) => format!("{s:?}"),
        Value::Obj(o) => match o.val().str() {
            Some(s) => s.to_string(),
            None => format!("<{}>", o.val().desc().name()),
        },
    }
}

/// Polls a future until it has been pending `n` times, and drops it at the
/// next time: `None`.
pub struct DroppedAfter<F>(Option<Pin<Box<F>>>, u32);

pub fn given_up<F: Future>(future: F, n: u32) -> DroppedAfter<F> {
    DroppedAfter(Some(Box::pin(future)), n)
}

impl<F: Future> Future for DroppedAfter<F> {
    type Output = Option<F::Output>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<F::Output>> {
        let future = self.0.as_mut().expect("it is there until the end");
        if let Poll::Ready(v) = future.as_mut().poll(cx) {
            return Poll::Ready(Some(v));
        }
        if self.1 == 0 {
            self.0 = None;
            return Poll::Ready(None);
        }
        self.1 -= 1;
        Poll::Pending
    }
}
