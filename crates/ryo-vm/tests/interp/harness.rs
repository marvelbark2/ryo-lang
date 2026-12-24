//! Runs a case, with everything that a test may want to change of it, and
//! writes down what was seen in a form that two runs can be compared in.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt::Write;
use std::rc::Rc;

use ryo_ir::image::Image;
use ryo_ir::lir::abi::SignalKind as CodeSignal;
use ryo_ir::lir::examples::{End, Fails};
use ryo_ir::lir::frame::FrameSite;
use ryo_ir::lir::func::Pos;
use ryo_ir::lir::id::{ConstId, FuncId};
use ryo_ir::lir::inst::{Inst, Op};
use ryo_ir::lir::operand::CheckMode;
use ryo_ir::lir::ty::Kind as CodeKind;
use ryo_rt::abi::testing::{EffectEvent, MarkOp, RecordingEffects, TestEnd, TestHost};
use ryo_rt::abi::{
    Failure, Fault, FaultKind, Item, NativeCx, NewBody, NewObj, SignalKind, Val, Value,
};
use ryo_rt::coll::{MapBuilder, MapRef};
use ryo_rt::desc::{DescId, Kind, OwnerHooks};
use ryo_rt::layout::Word;
use ryo_rt::region::{FrozenHeap, Region};
use ryo_rt::text::literal::Patterns;
use ryo_vm::interp::testing::{
    Answer, Asked, Ended, GiveUp, OpaqueType, Reply, ScriptedRuntime, constants, descs,
    evaluate_lets, patterns, run_chain,
};
use ryo_vm::interp::{Frozen, Lets, Program, Runtime, Spot, Trace, Watch};

use crate::interp_cases::{self as given, Case, CaseRun, Mark};
use crate::natives::linked;

/// More steps than a run of a case takes.
pub const PLENTY: u32 = 100_000;

/// What is different from what the run says.
#[derive(Clone, Debug)]
pub struct Way {
    /// The steps of a turn.
    pub budget: Option<u32>,
    /// A signal comes at this step.
    pub at_step: Option<(u64, SignalKind)>,
    /// A signal comes in this wait.
    pub at_wait: Option<(usize, SignalKind)>,
    /// The chain is given up.
    pub give_up: GiveUp,
    /// The arguments are objects of the region that nobody else holds, and
    /// not constants.
    pub fresh: bool,
    /// The frames that other chains of the task have.
    pub frames: u64,
}

impl Way {
    /// As the run says.
    pub const PLAIN: Way = Way {
        budget: None,
        at_step: None,
        at_wait: None,
        give_up: GiveUp::Never,
        fresh: true,
        frames: 0,
    };
}

/// What has come out of a run.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Seen {
    /// Its end, as [`shown_end`] writes it.
    pub end: String,
    /// What was logged.
    pub logged: Vec<String>,
    /// The waits: the place, the steps before, the signal.
    pub waits: Vec<String>,
    /// Whether each of them is the yield of a check that holds signals back.
    pub holds: Vec<bool>,
    /// The steps of `signal_check`.
    pub steps: u64,
    /// The most frames there were.
    pub deepest: u64,
    /// The questions to the runtime, but for waits.
    pub asked: Vec<String>,
    /// What the savepoint instructions did.
    pub effects: Vec<EffectEvent>,
    /// The calls that a failure gave up on its way out of the chain.
    pub calls: Vec<Pos>,
    /// The instructions that were done, and the faults of the others.
    pub told: Told,
}

/// What the interpreter has told of its steps.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Told {
    /// Every instruction that was begun.
    pub begun: BTreeSet<Op>,
    /// Every fault that began at an instruction.
    pub faults: BTreeSet<(Op, &'static str)>,
    /// Every `signal_check` that was begun, and whether it holds signals
    /// back.
    pub checks: Vec<bool>,
    /// The places of the frames made and gone.
    pub frames: Vec<(bool, FuncId)>,
    /// An instruction without a site has failed.
    pub without_site: bool,
    /// Every signal that began at an instruction, in order. A frame that it
    /// passes on its way out is not one more.
    pub signals: Vec<SignalKind>,
}

/// Writes down what it is told.
struct Recorder<'p, 'f> {
    program: &'p Program<'f>,
    told: Rc<RefCell<Told>>,
    /// The marks that a register got, and what the instructions did.
    marks: Rc<RefCell<Vec<u64>>>,
    effects: RecordingEffects<'p>,
    /// The last that it was told is that a frame has gone.
    gone: bool,
}

/// Whether the instruction is a check that holds signals back.
fn holds(inst: &Inst<'_>) -> bool {
    matches!(
        inst,
        Inst::SignalCheck {
            mode: CheckMode::Hold
        }
    )
}

impl Recorder<'_, '_> {
    fn inst(&self, spot: Spot) -> Inst<'_> {
        let f = &self.program.image().functions()[spot.func.index()];
        f.instr(spot.at).expect("an instruction").inst
    }

    fn op(&self, spot: Spot) -> Op {
        self.inst(spot).op()
    }
}

impl Watch for Recorder<'_, '_> {
    fn frame_made(&mut self, func: FuncId, _: &[Word]) {
        self.told.borrow_mut().frames.push((true, func));
    }

    fn frame_gone(&mut self, func: FuncId, _: &[Word]) {
        self.gone = true;
        self.told.borrow_mut().frames.push((false, func));
    }

    fn before(&mut self, spot: Spot, _: &[Word]) {
        self.gone = false;
        let inst = self.inst(spot);
        let mut told = self.told.borrow_mut();
        told.begun.insert(inst.op());
        if inst.op() == Op::SignalCheck {
            told.checks.push(holds(&inst));
        }
    }

    fn after(&mut self, spot: Spot, _: &[Word]) {
        if self.op(spot) == Op::Savepoint {
            let last = self.effects.log().into_iter().rev().find_map(|e| match e {
                EffectEvent::Mark(id) => Some(id),
                _ => None,
            });
            self.marks.borrow_mut().extend(last);
        }
    }

    fn failed(&mut self, spot: Spot, failure: &Failure<'_>, trace: &Trace) {
        let op = self.op(spot);
        let mut told = self.told.borrow_mut();
        if let Failure::Fault(f) = failure {
            // It has not passed the instruction where it begins.
            if trace.began.is_none() {
                told.faults.insert((op, f.kind.name()));
            }
        }
        // The trace leaves out the functions that lowering added, so it does
        // not say where a signal begins. A call that is given up comes right
        // after the frame of its callee has gone.
        let passes = std::mem::take(&mut self.gone) || op == Op::Rethrow;
        if let (Failure::Signal(kind), false) = (failure, passes) {
            told.signals.push(*kind);
        }
        told.without_site |= spot.site.is_none();
    }
}

/// The instruction at which a frame stands, and its position.
fn instruction<'p>(program: &'p Program<'_>, at: FrameSite) -> (Pos, Inst<'p>) {
    let f = &program.image().functions()[at.func.index()];
    let site = &f.sites()[at.site.index()];
    (site.pos, f.instr(site.at).expect("an instruction").inst)
}

/// Whether the runtime of the test makes what the wait of such an instruction
/// yields.
fn is_answered(op: Op) -> bool {
    !matches!(
        op,
        Op::Savepoint | Op::ReleaseSavepoint | Op::Rollback | Op::CallNativeWait
    )
}

/// Loads a case, and gives it to `then`.
pub fn load<T>(case: &Case, then: impl FnOnce(&Loaded<'_, '_>) -> T) -> T {
    // The body of a query is of no concern here.
    static HOOKS: OwnerHooks = OwnerHooks::slots();
    let types = case.image.types().iter();
    let queries = types.filter(|(_, e)| matches!(e.kind, CodeKind::Query { .. }));
    let queries = queries.map(|(ty, _)| OpaqueType {
        ty,
        hooks: &HOOKS,
        constant: |_, _, _| unreachable!("there are no constants of a query"),
    });
    load_with(&case.image, &queries.collect::<Vec<_>>(), then)
}

/// The same for an image with opaque types. It is linked with the natives of
/// [`crate::natives`].
///
/// [`ryo_vm::interp::testing::with_program`] does the same for an image without
/// natives.
pub fn load_with<T>(
    image: &Image,
    opaque: &[OpaqueType],
    then: impl FnOnce(&Loaded<'_, '_>) -> T,
) -> T {
    if let Err(refusal) = ryo_ir::verify::verify(image) {
        panic!("the verifier refuses the image: {refusal:?}");
    }
    let descs = descs(image, opaque);
    let heap = FrozenHeap::new(&descs);
    let constants = constants(image, &descs, &heap, opaque);
    let lets = Lets::new(image.lets().len());
    let natives = linked(image);
    let patterns = patterns(image);
    // SAFETY: the verifier has passed the image. The descriptors, the
    // constants, the natives and the values of the `let`s are made of it,
    // here and in the next line.
    let program = unsafe { Program::new(image, &descs, &constants, &lets, &natives) };
    evaluate_lets(&program, &heap, &lets, &patterns);
    then(&Loaded {
        program: &program,
        patterns: &patterns,
    })
}

/// A program that can be run.
pub struct Loaded<'p, 'f> {
    /// The program.
    pub program: &'p Program<'f>,
    /// Its patterns.
    pub patterns: &'p Patterns,
}

impl Loaded<'_, '_> {
    /// Runs `entry` once and checks what holds of each run: nothing is left
    /// in the region or on the stack, no reader is open, and a mark that is
    /// open is one that the run was not to end.
    pub fn play(&self, entry: FuncId, r: &CaseRun, way: &Way) -> Seen {
        let program = self.program;
        let region = Region::new();
        let effects = RecordingEffects::new();
        for (mark, answer) in &r.script.savepoints {
            effects.plan(mark_op(*mark), test_end(answer));
        }
        let mut host = TestHost::over(&region, program.descs())
            .with_effects(effects.clone())
            .with_service(self.patterns.clone());
        let (args, runtime) = {
            let mut make = Maker {
                cx: NativeCx::new(&mut host),
                program,
                fresh: way.fresh,
            };
            (make.values(&r.run.args), make.runtime(r, way))
        };
        runtime.words().depth.set(way.frames);
        let told = Rc::new(RefCell::new(Told::default()));
        let marks = Rc::new(RefCell::new(Vec::new()));
        let recorder = Recorder {
            program,
            told: told.clone(),
            marks: marks.clone(),
            effects: effects.clone(),
            gone: false,
        };
        let ended = run_chain(
            &mut host,
            program,
            &runtime,
            recorder,
            entry,
            args,
            way.give_up,
        );
        let end = match &ended {
            Ended::Done(v) => format!("done {}", shown_value(v)),
            Ended::Failed(f) => format!("failed {}", shown_failure(f)),
            Ended::GivenUp => "given up".into(),
        };
        let mut failed = runtime.take_failed();
        let (end, calls) = match (&ended, failed.pop()) {
            (Ended::Failed(f), Some((g, trace))) => {
                assert_eq!(
                    shown_failure(f),
                    shown_failure(&g),
                    "what the runtime is told"
                );
                let calls = trace.calls.iter().map(|at| at.pos).collect();
                (format!("{end}{}", shown_place(&g, &trace)), calls)
            }
            (Ended::Failed(_), None) => panic!("the runtime is not told of a failure"),
            (_, Some(_)) => panic!("the runtime is told of a failure and there is none"),
            (_, None) => (end, Vec::new()),
        };
        assert!(failed.is_empty(), "the runtime is told twice of a failure");
        let one = |(f, t)| format!("{}{}", shown_failure(&f), shown_place(&f, &t));
        let logged = runtime.take_logged().into_iter().map(one).collect();
        let asked = runtime.take_asked().iter().map(shown_question).collect();
        let waits = runtime.waits();
        // A chain that is given up drops what it waits for, or what that has
        // yielded, while its frames are there. What savepoints and natives
        // yield is not made by the runtime, and a signal holds nothing: nobody
        // is told of those.
        let there = match (way.give_up, waits.last()) {
            (GiveUp::Waiting(_), Some(w)) => vec![w.depth],
            (GiveUp::Ended(_), Some(w))
                if w.signal.is_none() && is_answered(instruction(program, w.at).1.op()) =>
            {
                vec![w.depth]
            }
            _ => vec![],
        };
        if matches!(ended, Ended::GivenUp) {
            assert_eq!(runtime.given_up(), there, "the frames after what waited");
        }
        let waits = waits.iter().map(|w| {
            let (pos, inst) = instruction(program, w.at);
            (shown_wait(pos, w.steps, w.signal), holds(&inst))
        });
        let (waits, held): (Vec<_>, Vec<_>) = waits.unzip();
        let told = told.take();
        drop(ended);
        runtime.clear();

        assert_eq!(runtime.depth(), way.frames, "frames are left");
        assert_eq!(
            runtime.unwinds_seen(),
            told.signals,
            "the task unwinds by each signal, and is told of it once"
        );
        let (mut deep, mut deepest) = (0, 0);
        for (made, _) in &told.frames {
            deep = if *made { deep + 1 } else { deep - 1 };
            deepest = deepest.max(deep);
        }
        assert_eq!(deep, 0, "a frame has gone that nobody was told of");
        let steps = runtime.steps();
        assert_eq!(told.checks.len() as u64, steps, "each check is a step");
        assert_eq!(runtime.open_readers(), 0, "readers are left open");
        if !told.without_site {
            assert_eq!(region.stats().live(), 0, "objects are left ({end})");
        }
        let events = effects.log();
        let mut open = marks.take();
        open.retain(|id| {
            let taken = events.iter().position(|e| *e == EffectEvent::Mark(*id));
            let after = &events[taken.expect("it was taken")..];
            !after.iter().any(|e| match e {
                EffectEvent::Release(m) => m == id,
                EffectEvent::RollBack { mark, .. } => mark <= id,
                _ => false,
            })
        });
        let mut left = effects.open_marks();
        if matches!(way.give_up, GiveUp::Ended(_)) && left.len() > open.len() {
            // It was taken while the chain waited, which nobody was told.
            left.pop();
        }
        assert_eq!(left, open, "the marks that are open");
        if end.starts_with("done") {
            assert_eq!(open, [], "marks are left open");
        }
        Seen {
            end,
            logged,
            waits,
            holds: held,
            steps,
            deepest: deepest as u64,
            asked,
            effects: events,
            calls,
            told,
        }
    }

    /// What a run says that comes out of it, in the form of [`Seen`].
    pub fn expected(&self, r: &CaseRun) -> (String, Vec<String>, Vec<String>) {
        let fails = |f: &Fails| match f {
            Fails::Error { error, at } => {
                format!("{} at {}", self.constant(error), shown_pos(*at))
            }
            Fails::Fault { kind, at } => format!("{} at {}", kind.name(), shown_pos(*at)),
            Fails::Signal(s) => format!("{:?}", signal(*s)),
        };
        let end = match &r.run.end {
            End::Done(all) => {
                let all: Vec<_> = all.iter().map(|k| self.constant(k)).collect();
                match &all[..] {
                    [] => "done nothing".into(),
                    all => format!("done {}", all.join(", ")),
                }
            }
            End::Failed(f) => format!("failed {}", fails(f)),
        };
        let waits = r.run.waits.iter().map(|w| {
            let site = &self.program.image().functions()[w.func.index()].sites()[w.site.index()];
            shown_wait(site.pos, w.steps, w.signal.map(signal))
        });
        (
            end,
            r.run.logged.iter().map(fails).collect(),
            waits.collect(),
        )
    }

    fn constant(&self, k: &ConstId) -> String {
        match constant(self.program, *k) {
            Frozen::Null => shown(Item::Null),
            Frozen::Scalar(s) => shown(Item::Scalar(s)),
            Frozen::Obj(o) => shown(Item::Obj(o.val())),
        }
    }
}

/// Makes values of the region of a run.
struct Maker<'a, 'r, 'f> {
    cx: NativeCx<'a, 'r>,
    program: &'r Program<'f>,
    fresh: bool,
}

impl<'r> Maker<'_, 'r, '_> {
    fn value(&mut self, k: ConstId) -> Value<'r> {
        match (constant(self.program, k), self.fresh) {
            (Frozen::Null, _) => Value::Null,
            (Frozen::Scalar(s), _) => Value::Scalar(s),
            (Frozen::Obj(o), false) => Value::Obj(o.owned()),
            (Frozen::Obj(o), true) => fresh(&mut self.cx, Item::Obj(o.val())),
        }
    }

    fn values(&mut self, all: &[ConstId]) -> Vec<Value<'r>> {
        all.iter().map(|k| self.value(*k)).collect()
    }

    fn answer(&mut self, a: &given::Answer) -> Answer<'r> {
        let reply = match &a.reply {
            given::Reply::Values(all) => Reply::Values(self.values(all)),
            given::Reply::Query(ty) => {
                let d = &self.cx.descs()[DescId(ty.0)];
                let new = NewBody::new(&mut self.cx, d, 0, 0).expect("a body");
                Reply::Values(vec![Value::Obj(new.finish())])
            }
            given::Reply::Error(e) => match self.value(*e) {
                Value::Obj(e) => Reply::Error(e),
                v => panic!("{v:?} is no error"),
            },
            given::Reply::Fault(kind) => Reply::Fault(planned(kind.name())),
        };
        Answer::from(reply).after(a.waits)
    }

    /// The runtime that a run asks for, changed as `way` says.
    fn runtime(&mut self, r: &CaseRun, way: &Way) -> ScriptedRuntime<'r> {
        let script = &r.script;
        let budget = match (way.budget, script.budget) {
            (Some(n), _) => n,
            (None, 0) => PLENTY,
            (None, n) => n,
        };
        let mut runtime = ScriptedRuntime::new(budget);
        let steps = script.at_steps.iter().map(|(n, s)| (*n, signal(*s)));
        for (n, s) in steps.chain(way.at_step) {
            runtime = runtime.signal_at_step(n, s);
        }
        let waits = script.at_waits.iter().map(|(n, s)| (*n, signal(*s)));
        for (n, s) in waits.chain(way.at_wait) {
            runtime = runtime.signal_at_wait(n, s);
        }
        for a in &script.plans {
            runtime = runtime.plan(self.answer(a));
        }
        for a in &script.parallel {
            runtime = runtime.parallel(self.answer(a));
        }
        for items in &script.readers {
            let items: Vec<_> = items.iter().map(|a| self.answer(a)).collect();
            runtime = runtime.reader(items);
        }
        for (id, a) in &script.contexts {
            runtime = runtime.context(*id, self.answer(a));
        }
        runtime
    }
}

fn constant<'f>(program: &Program<'f>, k: ConstId) -> Frozen<'f> {
    program.constant(k).expect("a constant of the image")
}

/// The fault of this name that a script ends something with.
fn planned(name: &str) -> Fault {
    let kind = FaultKind::ALL.into_iter().find(|k| k.name() == name);
    Fault::new(kind.expect("a kind of both crates"), "as the script says")
}

fn mark_op(mark: Mark) -> MarkOp {
    match mark {
        Mark::Take => MarkOp::Mark,
        Mark::Release => MarkOp::Release,
        Mark::RollBack => MarkOp::RollBack,
    }
}

fn test_end(a: &given::Answer) -> TestEnd {
    match (&a.reply, a.waits) {
        (given::Reply::Values(_), 0) => TestEnd::Done,
        (given::Reply::Values(_), 1) => TestEnd::Wait,
        (given::Reply::Fault(k), 0) => TestEnd::Fail(planned(k.name())),
        (given::Reply::Fault(k), 1) => TestEnd::WaitThenFail(planned(k.name())),
        other => panic!("no savepoint ends so: {other:?}"),
    }
}

/// The signal of the other crate.
pub fn signal(s: CodeSignal) -> SignalKind {
    match s {
        CodeSignal::Cancel => SignalKind::Cancel,
        CodeSignal::Deadline => SignalKind::Deadline,
        CodeSignal::Retry => SignalKind::Retry,
    }
}

/// A copy of a value in the region of `cx`, down to its last part, with one
/// count of each object.
pub fn fresh<'r>(cx: &mut NativeCx<'_, 'r>, item: Item<'_>) -> Value<'r> {
    let v = match item {
        Item::Null => return Value::Null,
        Item::Scalar(s) => return Value::Scalar(s),
        Item::Obj(v) => v,
    };
    let d = cx
        .descs()
        .get(v.desc().id())
        .expect("a type of the program");
    Value::Obj(match d.kind() {
        Kind::Str | Kind::Id { .. } => {
            ryo_rt::text::value::new_str(cx, v.str().expect("a text")).expect("a `str`")
        }
        Kind::Bytes => {
            ryo_rt::bytes::value::new_bytes(cx, v.bytes().expect("bytes")).expect("`bytes`")
        }
        Kind::List { .. } => {
            let n = v.list_len().expect("a list");
            let mut new = NewObj::list(cx, d, n).expect("a list");
            for i in 0..n {
                match fresh(cx, v.list_get(i).expect("an element")) {
                    Value::Scalar(s) => new.push_scalar(s),
                    Value::Obj(o) => new.push(o),
                    Value::Null | Value::Void => new.push_null(),
                }
                .expect("an element");
            }
            new.finish().expect("a list")
        }
        Kind::Map { .. } => {
            let mut new = MapBuilder::new(cx, d).expect("a map");
            for (k, w) in MapRef::of(v).expect("a map").iter() {
                let (k, w) = (fresh(cx, k), fresh(cx, w));
                new.push(cx, k, w).expect("an entry");
            }
            new.finish()
        }
        Kind::Record { fields, .. } | Kind::Case { fields, .. } | Kind::Error { fields, .. } => {
            let mut new = NewObj::fields(cx, d).expect("an object");
            for i in 0..fields.len() {
                if v.field_present(i) == Some(false) {
                    new.set_absent(i).expect("a field");
                    continue;
                }
                match fresh(cx, v.field(i).expect("a field")) {
                    Value::Scalar(s) => new.set_scalar(i, s),
                    Value::Obj(o) => new.set(i, o),
                    Value::Null | Value::Void => new.set_null(i),
                }
                .expect("a field");
            }
            new.finish().expect("an object")
        }
        Kind::Closure { .. } => {
            let f = v.closure_function().expect("a function value");
            let new = NewObj::closure(cx, d, f).expect("a function value");
            new.finish().expect("nothing is captured")
        }
        kind => panic!("no test makes {kind:?}"),
    })
}

/// A value as text: every part of it, so two values that differ look
/// different.
pub fn shown_value(v: &Value<'_>) -> String {
    match v {
        Value::Void => "nothing".into(),
        Value::Null => shown(Item::Null),
        Value::Scalar(s) => shown(Item::Scalar(*s)),
        Value::Obj(o) => shown(Item::Obj(o.val())),
    }
}

/// The same of an item.
pub fn shown(item: Item<'_>) -> String {
    match item {
        Item::Null => "null".into(),
        Item::Scalar(s) => format!("{s:?}"),
        Item::Obj(v) => shown_object(v),
    }
}

fn shown_object(v: Val<'_>) -> String {
    let d = v.desc();
    let mut out = String::new();
    match d.kind() {
        Kind::Str | Kind::Id { .. } => write!(out, "{:?}", v.str().expect("a text")),
        Kind::Bytes => write!(out, "bytes {:?}", v.bytes().expect("bytes")),
        Kind::List { .. } => {
            let n = v.list_len().expect("a list");
            let all = (0..n).map(|i| shown(v.list_get(i).expect("an element")));
            write!(out, "[{}]", all.collect::<Vec<_>>().join(", "))
        }
        Kind::Map { .. } => {
            let all = MapRef::of(v).expect("a map").iter();
            let all = all.map(|(k, v)| format!("{}: {}", shown(k), shown(v)));
            write!(out, "{{{}}}", all.collect::<Vec<_>>().join(", "))
        }
        Kind::Record { fields, .. } | Kind::Case { fields, .. } | Kind::Error { fields, .. } => {
            let all = fields.iter().enumerate().map(|(i, f)| {
                let absent = v.field_present(i) == Some(false);
                match absent {
                    true => format!("{} absent", f.name),
                    false => format!("{}: {}", f.name, shown(v.field(i).expect("a field"))),
                }
            });
            let all = all.collect::<Vec<_>>().join(", ");
            write!(out, "{}({all})", d.name())
        }
        Kind::Closure { .. } => {
            write!(out, "{} f{:?}", d.name(), v.closure_function())
        }
        _ => write!(out, "a {}", d.name()),
    }
    .expect("a `String` takes everything");
    out
}

/// A failure, without its place and without the message of a fault, but
/// there is one.
fn shown_failure(f: &Failure<'_>) -> String {
    match f {
        Failure::Error(e) => shown(Item::Obj(e.val())),
        Failure::Fault(f) => {
            assert!(!f.message.is_empty(), "a fault without a message");
            f.kind.name().into()
        }
        Failure::Signal(s) => format!("{s:?}"),
    }
}

fn shown_place(f: &Failure<'_>, trace: &Trace) -> String {
    match (f, trace.began) {
        (Failure::Signal(_), _) => String::new(),
        (_, Some(at)) => format!(" at {}", shown_pos(at.pos)),
        (_, None) => " at no place".into(),
    }
}

fn shown_pos(p: Pos) -> String {
    format!("{}:{}", p.at.line, p.at.column)
}

fn shown_wait(p: Pos, steps: u64, signal: Option<SignalKind>) -> String {
    match signal {
        None => format!("{} after {steps}", shown_pos(p)),
        Some(s) => format!("{} after {steps}, {s:?}", shown_pos(p)),
    }
}

fn shown_question(q: &Asked<'_>) -> String {
    let all = |v: &[Value<'_>]| v.iter().map(shown_value).collect::<Vec<_>>().join(", ");
    match q {
        Asked::Plan(p, args) => format!("plan {p}({})", all(args)),
        Asked::Parallel(f) => {
            let f: Vec<_> = f.iter().map(|f| shown(Item::Obj(f.val()))).collect();
            format!("parallel {}", f.join(", "))
        }
        Asked::Reader(s) => format!("reader of {}", shown(Item::Obj(s.val()))),
        Asked::Context(c) => format!("context {c}"),
        Asked::Reported(c, None) => format!("report of {c}"),
        Asked::Reported(c, Some(class)) => format!("report of {c}: {class:?}"),
        Asked::Unreported(c) => format!("no report of {c}"),
    }
}
