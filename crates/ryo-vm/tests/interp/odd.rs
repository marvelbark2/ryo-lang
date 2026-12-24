//! What an image that is accepted cannot show by itself: the types of
//! others, a `let` or a service that is not there, two results, a savepoint
//! that ends with a signal, a panic, and what a watcher is told.

use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::rc::Rc;

use ryo_ir::image::{ConstValue, Image};
use ryo_ir::lir::id::{ConstId, FuncId, LetId};
use ryo_ir::lir::ty::{Kind, OpaqueClass};
use ryo_rt::abi::testing::{MarkOp, RecordingEffects, TestHost};
use ryo_rt::abi::{Due, Effect, HeldEffects, HeldStep, Mark, Recorded, SignalKind};
use ryo_rt::abi::{Failure, Fault, FaultKind, NativeCx, NewBody, Output, Owned};
use ryo_rt::abi::{Value, WriteStep};
use ryo_rt::desc::{Format, OwnerHooks};
use ryo_rt::layout::{Scalar, Word};
use ryo_rt::region::{FrozenHeap, Region};
use ryo_vm::interp::testing::{self, Ended, GiveUp, OpaqueType, ScriptedRuntime, run_chain};
use ryo_vm::interp::{Frozen, Lets, Program, Spot, Trace, Unwatched, Watch};
use ryo_vm::native::Natives;

use crate::harness::{PLENTY, Way, load, load_with};
use crate::interp_cases::{Case, Kit};

// ---- types of others ----

/// Writes the bytes of the body, or ends as they say.
fn write<'r>(
    _: &mut NativeCx<'_, 'r>,
    v: Owned<'r>,
    format: Format,
    mut out: Output,
) -> WriteStep<'r> {
    assert_eq!(format, Format::Text);
    let text = v.val().body_bytes().expect("a body");
    let text = core::str::from_utf8(text).expect("a text");
    match text {
        "no form" => WriteStep::NoForm(out),
        "fault" => {
            let fault = Fault::new(FaultKind::Encoding, "as the test says");
            WriteStep::Failed(Failure::Fault(fault))
        }
        "error" => WriteStep::Failed(Failure::Error(v)),
        "wait" => WriteStep::wait(async move { unreachable!("nobody waits for it") }),
        "bytes" => {
            out.push_bytes(&[0xff]);
            WriteStep::Done(out)
        }
        _ => {
            out.push_str(text);
            WriteStep::Done(out)
        }
    }
}

static HOOKS: OwnerHooks = OwnerHooks::slots().with_write(write);

#[test]
fn an_opaque_value_is_written_by_its_owner() {
    let mut kit = Kit::new("opaque");
    let class = OpaqueClass::Data {
        encodable: true,
        constant_time: false,
    };
    let path = kit.ty("path", Kind::Opaque { class });
    kit.code(
        "fn $it function @1:0 direct ($path borrow) -> ($str)
          r0: ref $path
          r1: own $str
        b0:
          r1 = text_build [$\"<\", r0, r0, $\">\"] @1:1
          return (r1)",
    );
    for (i, (text, end)) in [
        ("a", "$\"<aa>\""),
        ("no form", "fault internal 1:1"),
        ("fault", "fault encoding 1:1"),
        ("error", "fault internal 1:1"),
        ("wait", "fault internal 1:1"),
        ("bytes", "fault internal 1:1"),
    ]
    .into_iter()
    .enumerate()
    {
        kit.constant(&format!("v{i}"), path, ConstValue::FromText(text.into()));
        kit.run(text, &format!("$v{i} => {end}"));
    }
    let case = kit.finish();
    let path = OpaqueType {
        ty: path,
        hooks: &HOOKS,
        constant: |cx, ty, value| {
            let ConstValue::FromText(text) = value else {
                panic!("{value:?} is no text");
            };
            let d = &cx.descs()[ty];
            let mut new = NewBody::new(cx, d, 0, text.len()).expect("a body");
            new.bytes_mut().copy_from_slice(text.as_bytes());
            Ok(new.finish())
        },
    };
    load_with(&case.image, &[path], |l| {
        for r in &case.runs {
            let way = Way {
                fresh: false,
                ..Way::PLAIN
            };
            let seen = l.play(case.entry, r, &way);
            assert_eq!(seen.end, l.expected(r).0, "{}", r.run.about);
        }
    });
}

// ---- what is not there ----

/// `it` catches what `reads` meets, which has a handler of its own, a list
/// and a text.
fn reads(what: &str) -> Case {
    let mut kit = Kit::new("reads");
    kit.pattern("re", "[0-9]+");
    kit.code(
        "fn $init let @3:0 direct () -> ($int)
          r0: $int
        b0:
          r0 = const $7
          return (r0)",
    );
    kit.top_let("x", "$int", "init");
    kit.code(&format!(
        "fn $reads function @2:0 direct ($strs move) -> ($str)
          r0: own $strs
          r1: own $str
          r2: $bool
          r3: own failure
          r4: ref $str
          r5: $int
          h0: catch faults b1 r3
        b0:
          r1 = text_build [] @2:1 h0
          r4 = const $\"\"
          r5 = const $0
          r2 = const $false
          {what}
          release r1
          r1 = text_build [r2, r5] @2:2 h0
          release r0
          return (r1)
        b1:
          release r3
          release r0
          r4 = const $\"its own\"
          r1 = retain r4
          return (r1)
        fn $it function @1:0 direct ($strs move) -> ($str)
          r0: own $strs
          r1: own $str
          r2: own failure
          h0: catch faults b1 r2
        b0:
          r1 = call $reads, (move r0) @1:1 h0
          return (r1)
        b1:
          r1 = fault_name r2 @1:2
          release r2
          return (r1)"
    ));
    kit.list("ab", "$strs", "$\"a\", $\"b\"");
    kit.run("this", "$ab => $\"internal\"");
    kit.finish()
}

/// Runs a case without its `let`s and without the service `Patterns`.
/// `call` says which function, and `then` sees the end.
fn play_without(case: &Case, func: &str, then: impl FnOnce(&Ended<'_>, &ScriptedRuntime<'_>)) {
    let image = &case.image;
    ryo_ir::verify::verify(image).expect("an image that keeps the rules");
    let descs = testing::descs(image, &[]);
    let heap = FrozenHeap::new(&descs);
    let constants = testing::constants(image, &descs, &heap, &[]);
    let lets = Lets::new(image.lets().len());
    let natives = Natives::default();
    // SAFETY: the verifier has passed the image, and the rest is made of it.
    let program = unsafe { Program::new(image, &descs, &constants, &lets, &natives) };
    let region = Region::new();
    let mut host = TestHost::over(&region, &descs);
    let runtime = ScriptedRuntime::new(PLENTY);
    let functions = image.functions().iter();
    let mut named = functions.zip(0..).filter(|(f, _)| f.name() == func);
    let func = FuncId(named.next().expect("a function").1);
    let arg = case.runs[0].run.args[0];
    let Some(Frozen::Obj(arg)) = program.constant(arg) else {
        panic!("a list");
    };
    let args = vec![Value::Obj(arg.owned())];
    let ended = run_chain(
        &mut host,
        &program,
        &runtime,
        Unwatched,
        func,
        args,
        GiveUp::Never,
    );
    assert_eq!(runtime.depth(), 0);
    then(&ended, &runtime);
    drop(ended);
    runtime.clear();
}

/// An instruction without a site that meets what must not be ends its
/// function, past the handlers that it has, and its caller's see that.
#[test]
fn what_is_not_there_is_the_callers_failure() {
    for what in ["r5 = let_get $x", "r2 = matches r4, $re"] {
        let case = reads(what);
        // With both, all is well.
        load(&case, |l| {
            let seen = l.play(case.entry, &case.runs[0], &Way::PLAIN);
            assert!(!seen.told.without_site, "{what}");
            assert_ne!(seen.end, "done \"internal\"", "{what}");
        });
        play_without(&case, "it", |ended, runtime| {
            let Ended::Done(Value::Obj(name)) = ended else {
                panic!("{what}: {ended:?}");
            };
            assert_eq!(name.val().str(), Some("internal"), "{what}");
            assert_eq!(runtime.take_failed().len(), 0, "{what}");
        });
        // Entered from outside, it is the failure of the chain.
        play_without(&case, "reads", |ended, runtime| {
            let Ended::Failed(Failure::Fault(fault)) = ended else {
                panic!("{what}: {ended:?}");
            };
            assert_eq!(fault.kind, FaultKind::Internal, "{what}");
            assert_eq!(runtime.take_failed().len(), 1, "{what}");
        });
    }
}

/// The first value of a `let` stays, and a number that is none has no place.
#[test]
fn a_let_is_set_once() {
    let (one, two) = (Scalar::Int(1), Scalar::Int(2));
    let lets = Lets::new(1);
    assert!(lets.get(LetId(0)).is_none());
    lets.set(LetId(0), Frozen::Scalar(one)).expect("the first");
    for id in [LetId(0), LetId(1)] {
        let back = lets.set(id, Frozen::Scalar(two));
        assert!(matches!(back, Err(Frozen::Scalar(n)) if n == two), "{id}");
    }
    assert!(matches!(lets.get(LetId(0)), Some(Frozen::Scalar(n)) if n == one));
    assert!(lets.get(LetId(1)).is_none());
}

/// A function with two results cannot be called from outside: what was moved
/// to it is given back.
#[test]
fn two_results_are_refused() {
    let mut kit = Kit::new("two results");
    kit.code(
        "fn $it function @1:0 direct ($strs move, $int borrow) -> ($strs, $int)
          r0: own $strs
          r1: $int
        b0:
          return (r0, r1)",
    );
    kit.list("ab", "$strs", "$\"a\", $\"b\"");
    kit.run("this", "$ab, $1 => $ab");
    let case = kit.finish();
    load(&case, |l| {
        let seen = l.play(case.entry, &case.runs[0], &Way::PLAIN);
        assert_eq!(seen.end, "failed internal at no place");
        assert_eq!(seen.deepest, 0);
    });
}

// ---- a signal that nobody has delivered ----

/// The effects for tests, but one operation of the marks ends with `Retry`:
/// at once, or after a wait.
struct Retries<'r> {
    effects: RecordingEffects<'r>,
    op: Option<MarkOp>,
    waits: bool,
}

impl Retries<'_> {
    /// `step`, unless it is the operation that ends so.
    fn or_retry<'r, T: 'r>(&self, op: MarkOp, step: HeldStep<'r, T>) -> HeldStep<'r, T> {
        const RETRY: Failure<'_> = Failure::Signal(SignalKind::Retry);
        match self.op == Some(op) {
            false => step,
            true if self.waits => HeldStep::wait(async { Err(RETRY) }),
            true => HeldStep::Failed(RETRY),
        }
    }
}

impl<'r> HeldEffects<'r> for Retries<'r> {
    fn mark(&mut self) -> HeldStep<'r, Mark> {
        let step = self.effects.mark();
        self.or_retry(MarkOp::Mark, step)
    }

    fn release(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        let step = self.effects.release(mark);
        self.or_retry(MarkOp::Release, step)
    }

    fn roll_back(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        let step = self.effects.roll_back(mark);
        self.or_retry(MarkOp::RollBack, step)
    }

    fn record(&mut self, effect: Effect<'r>) -> Result<Recorded<'r>, Fault> {
        self.effects.record(effect)
    }

    fn commit_to_come(&self) -> bool {
        self.effects.commit_to_come()
    }

    fn next_after_commit(&mut self) -> Option<Due<'r>> {
        self.effects.next_after_commit()
    }

    fn next_after_response(&mut self) -> Option<Owned<'r>> {
        self.effects.next_after_response()
    }

    fn take_collected(&mut self, ty: TypeId) -> Vec<Box<dyn Any>> {
        self.effects.take_collected(ty)
    }
}

/// The name of an instruction, and the signals by which the task unwinds before
/// it.
type Noted = (&'static str, Vec<SignalKind>);

/// Notes these before each instruction.
struct Unwinding<'p> {
    image: &'p Image,
    runtime: ScriptedRuntime<'p>,
    noted: Rc<RefCell<Vec<Noted>>>,
}

impl Watch for Unwinding<'_> {
    fn before(&mut self, spot: Spot, _: &[Word]) {
        let f = &self.image.functions()[spot.func.index()];
        let inst = f.instr(spot.at).expect("an instruction").inst;
        let seen = self.runtime.unwinds_seen();
        self.noted.borrow_mut().push((inst.info().name, seen));
    }
}

/// The task is told of the signal before the deferred code begins, so that
/// this is not cut off by the next one, and it is told once.
#[test]
fn a_savepoint_that_ends_with_a_signal_begins_the_unwinding() {
    let mut kit = Kit::new("retries");
    kit.code(
        "fn $it function @1:0 suspending ($int borrow) -> ()
          r0: $int
          r1: mark
          r2: own failure
          r3: own failure
          r4: $int
          h0: cleanup b2 r2
          h1: catch faults b1 r3 outer h0
        b0:
          r4 = const $7
          r1 = savepoint @1:1 h0
          r4 = int_rem r4, r0 @1:2 h1
          release_savepoint r1 @1:3 h0
          return ()
        b1:
          rollback r1, r3 @1:4 h0
          release r3
          return ()
        b2:
          signal_check hold @1:5
          rethrow r2 @1:6",
    );
    kit.run("a mark is released", "$1 => ");
    kit.run("a mark is rolled back", "$0 => ");
    let case = kit.finish();
    let retry = vec![SignalKind::Retry];
    for (op, by) in [
        (Some(MarkOp::Mark), 1),
        (Some(MarkOp::Release), 1),
        (Some(MarkOp::RollBack), 0),
        // A fault that is caught is no signal.
        (None, 0),
    ] {
        for waits in [false, true] {
            testing::with_program(&case.image, &[], |program, _| {
                let region = Region::new();
                let effects = Retries {
                    effects: RecordingEffects::new(),
                    op,
                    waits,
                };
                let mut host = TestHost::over(&region, program.descs()).with_effects(effects);
                let runtime = ScriptedRuntime::new(PLENTY);
                let noted = Rc::default();
                let watch = Unwinding {
                    image: &case.image,
                    runtime: runtime.clone(),
                    noted: Rc::clone(&noted),
                };
                let args = vec![Value::Scalar(Scalar::Int(by))];
                let func = case.entry;
                let never = GiveUp::Never;
                let ended = run_chain(&mut host, program, &runtime, watch, func, args, never);
                let noted = noted.take();
                let deferred: Vec<_> = noted
                    .into_iter()
                    .skip_while(|(name, _)| *name != "signal_check")
                    .collect();
                if op.is_none() {
                    assert!(matches!(ended, Ended::Done(Value::Void)), "{ended:?}");
                    assert_eq!((deferred, runtime.unwinds_seen()), (vec![], vec![]));
                    return;
                }
                let retried = matches!(ended, Ended::Failed(Failure::Signal(SignalKind::Retry)));
                assert!(retried, "{op:?}: {ended:?}");
                let told = [("signal_check", retry.clone()), ("rethrow", retry.clone())];
                assert_eq!(deferred, told, "{op:?}, waits: {waits}");
                assert_eq!(runtime.unwinds_seen(), retry, "{op:?}, waits: {waits}");
                drop(ended);
                runtime.clear();
            });
        }
    }
}

// ---- a watcher ----

/// Says what it is told, and panics at one step if it is to.
struct Teller<'p> {
    image: &'p Image,
    said: Rc<RefCell<Vec<String>>>,
    panics_at: Option<usize>,
    steps: usize,
}

impl Teller<'_> {
    fn say(&self, what: String) {
        self.said.borrow_mut().push(what);
    }

    fn name(&self, spot: Spot) -> String {
        let f = &self.image.functions()[spot.func.index()];
        let inst = f.instr(spot.at).expect("an instruction").inst;
        format!("{} {}", spot.func, inst.info().name)
    }
}

impl Watch for Teller<'_> {
    fn frame_made(&mut self, func: FuncId, frame: &[Word]) {
        self.say(format!("made {func} of {}", frame.len()));
    }

    fn frame_gone(&mut self, func: FuncId, _: &[Word]) {
        self.say(format!("gone {func}"));
    }

    fn before(&mut self, spot: Spot, _: &[Word]) {
        if self.panics_at == Some(self.steps) {
            // Without the message that `panic!` prints.
            resume_unwind(Box::new("as the test says"));
        }
        self.steps += 1;
        self.say(format!("before {}", self.name(spot)));
    }

    fn after(&mut self, spot: Spot, _: &[Word]) {
        self.say(format!("after {}", self.name(spot)));
    }

    fn failed(&mut self, spot: Spot, failure: &Failure<'_>, trace: &Trace) {
        let class = match failure {
            Failure::Error(_) => "error",
            Failure::Fault(_) => "fault",
            Failure::Signal(_) => "signal",
        };
        let calls = trace.calls.len();
        self.say(format!(
            "{class} at {} after {calls} calls",
            self.name(spot)
        ));
    }
}

/// `it` calls `less`, which waits once and then fails for 0.
fn watched() -> Case {
    let mut kit = Kit::new("watched");
    kit.code(
        "fn $less function @2:0 suspending ($int borrow, $strs move) -> ($int)
          r0: $int
          r1: own $strs
          r2: $int
          r3: $int
        b0:
          signal_check deliver @2:1
          r2 = const $100
          r3 = int_rem r2, r0 @2:2
          release r1
          return (r3)
        fn $it function @1:0 suspending ($int borrow, $strs move) -> ($int)
          r0: $int
          r1: own $strs
          r2: $int
          r3: own failure
          h0: catch faults b1 r3
        b0:
          r2 = call_wait $less, (r0, move r1) @1:1 h0
          return (r2)
        b1:
          release r3
          return (r0)",
    );
    kit.list("ab", "$strs", "$\"a\", $\"b\"");
    kit.run("this", "$0, $ab => $0");
    kit.run("that", "$7, $ab => $2");
    kit.finish()
}

/// Runs the case with a teller. `true` if it has panicked: after a wait
/// `ryo-rt` catches that, and makes a fault of it that no chain has told of.
fn tell(case: &Case, run: usize, panics_at: Option<usize>) -> (Vec<String>, bool) {
    testing::with_program(&case.image, &[], |program, _| {
        let said = Rc::new(RefCell::new(Vec::new()));
        let region = Region::new();
        let mut host = TestHost::over(&region, program.descs());
        let runtime = ScriptedRuntime::new(1);
        let constant = |k: &ConstId| match program.constant(*k).expect("a constant") {
            Frozen::Null => Value::Null,
            Frozen::Scalar(s) => Value::Scalar(s),
            Frozen::Obj(o) => Value::Obj(o.owned()),
        };
        let args = case.runs[run].run.args.iter().map(constant).collect();
        let teller = Teller {
            image: &case.image,
            said: said.clone(),
            panics_at,
            steps: 0,
        };
        let ended = catch_unwind(AssertUnwindSafe(|| {
            let ended = run_chain(
                &mut host,
                program,
                &runtime,
                teller,
                case.entry,
                args,
                GiveUp::Never,
            );
            matches!(ended, Ended::Failed(_))
        }));
        assert_eq!(runtime.depth(), 0, "{panics_at:?}");
        let told = !runtime.take_failed().is_empty();
        runtime.clear();
        (said.take(), ended.map_or(true, |failed| failed && !told))
    })
}

#[test]
fn a_watcher_is_told_of_every_step() {
    let case = watched();
    let begin = [
        "made f1 of 7",
        "before f1 call_wait",
        "made f0 of 7",
        "before f0 signal_check",
        "after f0 signal_check",
        "before f0 const",
        "after f0 const",
        "before f0 int_rem",
    ];
    let (said, _) = tell(&case, 0, None);
    assert_eq!(said[..begin.len()], begin);
    let failing = [
        "fault at f0 int_rem after 0 calls",
        "gone f0",
        "fault at f1 call_wait after 0 calls",
        "before f1 release",
        "after f1 release",
        "before f1 return",
        "gone f1",
    ];
    assert_eq!(said[begin.len()..], failing);

    let (said, _) = tell(&case, 1, None);
    assert_eq!(said[..begin.len()], begin);
    let returning = [
        "after f0 int_rem",
        "before f0 release",
        "after f0 release",
        "before f0 return",
        "gone f0",
        "after f1 call_wait",
        "before f1 return",
        "gone f1",
    ];
    assert_eq!(said[begin.len()..], returning);
}

/// A panic in the loop, before the wait and after it, gives back the depth
/// and leaves the region its counts.
#[test]
fn a_panic_at_every_instruction() {
    let case = watched();
    // The instructions of both functions that each run executes.
    for (run, count) in [(0, 6), (1, 7)] {
        for step in 0..count {
            if cfg!(miri) && (run, step) == (0, 4) {
                // The failure that was caught is in its register, and is lost
                // with it (the notes of `ryo_vm::interp`): Miri reports that.
                continue;
            }
            let (_, panicked) = tell(&case, run, Some(step));
            assert!(panicked, "run {run}, step {step}");
        }
        let (said, panicked) = tell(&case, run, Some(count));
        assert!(!panicked, "run {run}");
        assert_eq!(said.last().map(|s| &s[..]), Some("gone f1"));
    }
}
