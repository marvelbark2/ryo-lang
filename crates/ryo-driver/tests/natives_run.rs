//! The natives of the library as a program gets them: the whole table, with the
//! marks of `std/sig`, linked to an image and called by its code, on tasks.
//!
//! The image is written by hand as a compiler would make it from
//!
//! ```text
//! let count = atom(4)
//! let note = atom("a")
//! ```
//!
//! and a few functions without parameters, which the turns of these tests call.
//! What the natives do in detail is tested where they are; what is tested here
//! is that library, table, image, interpreter and tasks fit together.

#![forbid(unsafe_code)]

use std::future::{Future, poll_fn};
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use ryo_ir::image::{ConstValue, Constant, Image, ImageBuilder};
use ryo_ir::lir::abi::{
    NativeDecl, NativeParam, ParamForm, ResultShape, SlotType, TypeArg, ValueOf,
};
use ryo_ir::lir::func::{Param, Signature};
use ryo_ir::lir::id::{ConstId, LetId, TypeId};
use ryo_ir::lir::ty::{FieldDecl, Kind, OpaqueClass, Ret, TyRef};
use ryo_ir::text::assemble;
use ryo_rt::abi::SignalKind::Cancel;
use ryo_rt::abi::{Owned, Value};
use ryo_rt::atom::Atoms;
use ryo_rt::layout::Scalar;
use ryo_rt::task::testing::{Point, Sim};
use ryo_rt::task::{Task, Turn, TurnEnd, TurnFailure, TurnKind};
use ryo_vm::backend::{Loaded, Vm, testing};
use ryo_vm::interp::Frozen;
use ryo_vm::interp::testing::OpaqueType;
use ryo_vm::native::{LinkError, Natives, Record};

const SLEEP: &str = "std_turns_sleep";

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// The records of the library, all of them.
fn records() -> Vec<Record> {
    let library = ryo_sig::std_library().expect("the library can be read");
    ryo_driver::natives::records(library).expect("each native has an entry")
}

/// The program, and the function values by which a turn enters it.
struct Code {
    image: Image,
    /// The two types of atoms.
    atoms: [TypeId; 2],
    /// Those that make the first values of `count` and of `note`.
    lets: [ConstId; 2],
    /// Sleeps for 10 ms, and gives 1.
    sleeps: ConstId,
    /// Adds 6 to `count` by a `get` and a `set`, and gives what a `get` gives
    /// then.
    counts: ConstId,
    /// `note`.
    reads: ConstId,
    /// Sleeps for 5 ms, makes `note` "z", and gives it.
    stores: ConstId,
    /// Updates `note` by a function value that has captured "b", sleeps for
    /// 10 ms, and gives its argument with "b" behind it.
    updates: ConstId,
}

fn code() -> Code {
    let mut b = ImageBuilder::new([0; 32]);
    b.add_file("src/natives.ryo");
    let (int, str) = (TyRef::of(TypeId::INT), TyRef::of(TypeId::STR));
    let span = TypeId::DURATION;

    // Its class is what the table has for the entry of the type.
    let class = match atom_type().class() {
        ryo_rt::desc::OpaqueClass::Function => OpaqueClass::Function,
        other => panic!("an atom is {other:?}, which no `let` can hold"),
    };
    let of_int = b.add_type("Atom<int>", Kind::Opaque { class });
    let of_str = b.add_type("Atom<str>", Kind::Opaque { class });

    // A function type and an environment of it.
    let mut function = |params: &[TyRef], result: TyRef, captures: &[FieldDecl]| {
        let kind = Kind::Function {
            params: params.into(),
            result: Ret::Value(result),
        };
        let function = b.add_type("a function", kind);
        let captures = captures.into();
        b.add_type("its environment", Kind::Closure { function, captures })
    };
    let to_int = function(&[], int, &[]);
    let to_str = function(&[], str, &[]);
    let to_ints = function(&[], of_int.into(), &[]);
    let to_strs = function(&[], of_str.into(), &[]);
    let step = function(&[str], str, &[FieldDecl::new("part", str)]);

    // Of these five the library marks `sleep` alone as one that waits. The type
    // of an atom differs from call to call.
    let t = TypeArg::new(0);
    let param = NativeParam::ordinary;
    let mut native = |symbol: &str, params: &[NativeParam], result| {
        b.add_native(NativeDecl {
            symbol: symbol.into(),
            params: params.into(),
            result,
            waits: symbol == SLEEP,
        })
    };
    let an_atom = ResultShape::Value(SlotType::Open { nullable: false });
    let of_t = param(ValueOf::Arg(t));
    let atom = native("std_turns_app_atom", &[of_t], an_atom);
    let get = native(
        "std_turns_app_get",
        &[param(ValueOf::OPEN)],
        ResultShape::Arg(t),
    );
    let set = native(
        "std_turns_app_set",
        &[param(ValueOf::OPEN), of_t],
        ResultShape::Void,
    );
    let update = native(
        "std_turns_app_update",
        &[param(ValueOf::OPEN), NativeParam::of_form(ParamForm::Block)],
        ResultShape::Arg(t),
    );
    let sleep = native(SLEEP, &[param(ValueOf::fixed(span))], ResultShape::Void);

    let mut constant = |ty: TypeId, v| b.add_constant(Constant::new(ty, v));
    let [four, six, one] = [4, 6, 1].map(|n| constant(TypeId::INT, ConstValue::Int(n)));
    let [ms5, ms10] = [5, 10].map(|n| constant(span, ConstValue::Duration(n * 1_000)));
    let [a, part, z] = ["a", "b", "z"].map(|s| constant(TypeId::STR, ConstValue::Str(s.into())));

    // The functions, in the order of their numbers.
    let enters = |env: TypeId| [Param::borrowed(env)];
    let count_is = b.declare(Signature::direct([], [of_int.into()]));
    let note_is = b.declare(Signature::direct([], [of_str.into()]));
    let count = b.add_let("count", of_int.into(), count_is);
    let note = b.add_let("note", of_str.into(), note_is);
    let make_count = b.declare(Signature::direct(enters(to_ints), [of_int.into()]));
    let make_note = b.declare(Signature::direct(enters(to_strs), [of_str.into()]));
    let sleeps = b.declare(Signature::suspending(enters(to_int), [int]));
    let counts = b.declare(Signature::direct(enters(to_int), [int]));
    let reads = b.declare(Signature::direct(enters(to_str), [str]));
    let stores = b.declare(Signature::suspending(enters(to_str), [str]));
    let appends = b.declare(Signature::suspending(
        [Param::borrowed(step), Param::borrowed(str)],
        [str],
    ));
    let updates = b.declare(Signature::suspending(enters(to_str), [str]));

    let (int, str) = (TypeId::INT, TypeId::STR);
    let text = format!(
        r#"
        fn {count_is} "count" let src0:1:0 direct () -> ({of_int})
          r0: {int}
          r1: own {of_int}
        b0:
          r0 = const {four}
          r1 = call_native {atom}, <{int} -> {of_int}>, (r0) @ src0:1:1
          return (r1)

        fn {note_is} "note" let src0:2:0 direct () -> ({of_str})
          r0: ref {str}
          r1: own {of_str}
        b0:
          r0 = const {a}
          r1 = call_native {atom}, <{str} -> {of_str}>, (r0) @ src0:2:1
          return (r1)

        fn {make_count} "make count" lambda src0:1:0 direct ({to_ints} borrow) -> ({of_int})
          r0: ref {to_ints}
          r1: own {of_int}
        b0:
          r1 = call {count_is}, () @ src0:1:2
          return (r1)

        fn {make_note} "make note" lambda src0:2:0 direct ({to_strs} borrow) -> ({of_str})
          r0: ref {to_strs}
          r1: own {of_str}
        b0:
          r1 = call {note_is}, () @ src0:2:2
          return (r1)

        fn {sleeps} "sleeps" lambda src0:3:0 suspending ({to_int} borrow) -> ({int})
          r0: ref {to_int}
          r1: {span}
          r2: {int}
        b0:
          r1 = const {ms10}
          call_native_wait {sleep}, <>, (r1) @ src0:3:1
          r2 = const {one}
          return (r2)

        fn {counts} "counts" lambda src0:4:0 direct ({to_int} borrow) -> ({int})
          r0: ref {to_int}
          r1: ref {of_int}
          r2: {int}
          r3: {int}
        b0:
          r1 = let_get {count}
          r2 = call_native {get}, <{int} -> {int}>, (r1) @ src0:4:1
          r3 = const {six}
          r2 = int_add r2, r3 @ src0:4:2
          call_native {set}, <{int}>, (r1, r2) @ src0:4:3
          r2 = call_native {get}, <{int} -> {int}>, (r1) @ src0:4:4
          return (r2)

        fn {reads} "reads" lambda src0:5:0 direct ({to_str} borrow) -> ({str})
          r0: ref {to_str}
          r1: ref {of_str}
          r2: own {str}
        b0:
          r1 = let_get {note}
          r2 = call_native {get}, <{str} -> {str}>, (r1) @ src0:5:1
          return (r2)

        fn {stores} "stores" lambda src0:6:0 suspending ({to_str} borrow) -> ({str})
          r0: ref {to_str}
          r1: ref {of_str}
          r2: {span}
          r3: ref {str}
          r4: own {str}
        b0:
          r2 = const {ms5}
          call_native_wait {sleep}, <>, (r2) @ src0:6:1
          r1 = let_get {note}
          r3 = const {z}
          call_native {set}, <{str}>, (r1, r3) @ src0:6:2
          r4 = call_native {get}, <{str} -> {str}>, (r1) @ src0:6:3
          return (r4)

        fn {appends} "appends" lambda src0:7:0 suspending ({step} borrow, {str} borrow) -> ({str})
          r0: ref {step}
          r1: ref {str}
          r2: {span}
          r3: ref {str}
          r4: own {str}
        b0:
          r2 = const {ms10}
          call_native_wait {sleep}, <>, (r2) @ src0:7:1
          r3 = field_get r0, .0
          r4 = text_build [r1, r3] @ src0:7:2
          return (r4)

        fn {updates} "updates" lambda src0:8:0 suspending ({to_str} borrow) -> ({str})
          r0: ref {to_str}
          r1: ref {of_str}
          r2: ref {str}
          r3: own {str}
          r4: own {step}
          r5: own {str}
        b0:
          r1 = let_get {note}
          r2 = const {part}
          r3 = retain r2
          r4 = new_closure {appends}, {step}, (r3)
          r5 = call_native_wait {update}, <{str} -> {str}>, (r1, r4) @ src0:8:1
          release r4
          return (r5)
        "#
    );
    let made = assemble(&text, &b).unwrap_or_else(|e| panic!("{e}\n{text}"));
    for (id, f) in made {
        b.define(id, f);
    }

    let mut value = |env: TypeId, f| b.add_constant(Constant::new(env, ConstValue::Function(f)));
    Code {
        atoms: [of_int, of_str],
        lets: [value(to_ints, make_count), value(to_strs, make_note)],
        sleeps: value(to_int, sleeps),
        counts: value(to_int, counts),
        reads: value(to_str, reads),
        stores: value(to_str, stores),
        updates: value(to_str, updates),
        image: b.finish().expect("an image"),
    }
}

/// The type of an atom, as the table has it.
fn atom_type() -> &'static ryo_rt::abi::OpaqueType {
    let mut all = ryo_driver::natives::types().flatten();
    all.find(|t| t.symbol() == "std_turns_atom")
        .expect("the type of an atom")
}

/// The program, loaded, and with the values of its `let`s.
struct World {
    code: Code,
    loaded: Arc<Loaded>,
    vm: Rc<Vm>,
    atoms: Atoms,
}

impl World {
    fn new() -> World {
        let code = code();
        let hooks = atom_type().hooks().expect("the hooks of an atom");
        let opaque = code.atoms.map(|ty| OpaqueType {
            ty,
            hooks,
            constant: |_, _, _| panic!("no constant is an atom"),
        });
        let loaded = testing::load(code.image.clone(), &opaque, &[&records()]);
        let loaded = Arc::new(loaded);
        let world = World {
            vm: Rc::new(Vm::new(loaded.clone())),
            atoms: Atoms::new(loaded.descs().clone()),
            loaded,
            code,
        };
        for (i, init) in world.code.lets.into_iter().enumerate() {
            let sim = world.sim();
            let loaded = &world.loaded;
            let turn = sim.runtime().turn(TurnKind::Test);
            let turn = turn.run([world.function(init)], async |task: Task<'_>, [init]| {
                let atom = task.call(&init, Vec::new()).await?;
                let set = loaded.set_let(LetId(i as u32), &atom);
                set.expect("an atom can be the value of a `let`");
                Ok(())
            });
            assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
        }
        world
    }

    fn sim(&self) -> Sim {
        Sim::builder(self.loaded.descs().clone(), self.vm.clone())
            .runtime(|b| b.service(self.atoms.clone()))
            .build()
    }

    fn function(&self, id: ConstId) -> Owned<'_> {
        match self.loaded.constant(id) {
            Some(Frozen::Obj(f)) => f.owned(),
            other => panic!("{other:?} is no function value"),
        }
    }

    /// A turn that calls this function. It leaves no object behind, however it
    /// ends.
    fn turn(&self, sim: &Sim, f: ConstId) -> Turn<'_, String> {
        let turn = sim.runtime().turn(TurnKind::Test);
        turn.run([self.function(f)], async |task: Task<'_>, [f]| {
            let end = task.call(&f, Vec::new()).await;
            let end = end.map(|v| match &v {
                Value::Scalar(Scalar::Int(n)) => n.to_string(),
                Value::Obj(o) => o.val().str().expect("a text").to_owned(),
                other => panic!("{other:?} is of no result here"),
            });
            assert_eq!(task.region().stats().live(), 0, "an object is left");
            end
        })
    }

    /// Calls this function where nothing else happens.
    fn call(&self, f: ConstId) -> String {
        let sim = self.sim();
        match sim.block_on(self.turn(&sim, f)) {
            TurnEnd::Value(v) => v,
            other => panic!("{other:?}"),
        }
    }
}

/// Nothing runs any more, and nothing is waited for.
fn at_rest(sim: &Sim) {
    assert_eq!((sim.runtime().live_tasks(), sim.time().timers()), (0, 0));
}

/// Both, side by side.
async fn both<A, B>(a: impl Future<Output = A>, b: impl Future<Output = B>) -> (A, B) {
    let (mut a, mut b) = (pin!(a), pin!(b));
    let (mut of_a, mut of_b) = (None, None);
    poll_fn(|cx| {
        if of_a.is_none()
            && let Poll::Ready(v) = a.as_mut().poll(cx)
        {
            of_a = Some(v);
        }
        if of_b.is_none()
            && let Poll::Ready(v) = b.as_mut().poll(cx)
        {
            of_b = Some(v);
        }
        match (of_a.take(), of_b.take()) {
            (Some(a), Some(b)) => Poll::Ready((a, b)),
            left => {
                (of_a, of_b) = left;
                Poll::Pending
            }
        }
    })
    .await
}

/// Whether `sleep` waits is known from its entry only. Without the mark the image
/// would not be linked.
#[test]
fn the_marks_of_the_library_reach_the_link() {
    let image = code().image;
    let records = records();
    let linked = Natives::link(&image, &[&records]).expect("each native is there");
    assert_eq!(linked.len(), 5);

    let unmarked = records.iter().map(|r| match r.symbol() {
        SLEEP => Record::new(*r.native(), false),
        _ => *r,
    });
    let unmarked: Vec<_> = unmarked.collect();
    let refused = Natives::link(&image, &[&unmarked]).map(|_| ());
    let symbol = SLEEP.into();
    assert_eq!(refused, Err(vec![LinkError::Waits { symbol }]));
}

#[test]
fn a_program_sleeps() {
    let w = World::new();
    let sim = w.sim();
    let end = sim.block_on(w.turn(&sim, w.code.sleeps));
    assert_eq!(end, TurnEnd::Value("1".into()));
    assert_eq!((sim.elapsed(), sim.waits_made("1")), (ms(10), 1));
    at_rest(&sim);
}

/// `atom`, `get` and `set`. The second turn finds what the first has left.
#[test]
fn a_program_reads_and_stores() {
    let w = World::new();
    for sum in ["10", "16"] {
        let sim = w.sim();
        let end = sim.block_on(w.turn(&sim, w.code.counts));
        assert_eq!(end, TurnEnd::Value(sum.into()));
        assert_eq!((sim.elapsed(), sim.waits_made("1")), (ms(0), 0));
    }
}

/// The function value sleeps, so `update` waits, though its entry has no mark.
#[test]
fn a_program_updates() {
    let w = World::new();
    assert_eq!(w.call(w.code.reads), "a");
    let sim = w.sim();
    let end = sim.block_on(w.turn(&sim, w.code.updates));
    assert_eq!(end, TurnEnd::Value("ab".into()));
    // The sleep is a wait of the function value and one of its caller.
    assert_eq!((sim.elapsed(), sim.waits_made("1")), (ms(10), 2));
    at_rest(&sim);
    assert_eq!(w.call(w.code.reads), "ab");
}

/// Another turn stores while the function value sleeps. So it is called once
/// more, with that value.
#[test]
fn an_update_begins_again() {
    let w = World::new();
    let sim = w.sim();
    let updates = w.turn(&sim, w.code.updates);
    let stores = w.turn(&sim, w.code.stores);
    let ends = sim.block_on(both(updates, stores));
    let value = |v: &str| TurnEnd::Value(v.to_owned());
    assert_eq!(ends, (value("zb"), value("z")));
    assert_eq!(sim.elapsed(), ms(20));
    assert_eq!((sim.waits_made("1"), sim.waits_made("2")), (4, 1));
    at_rest(&sim);
    assert_eq!(w.call(w.code.reads), "zb");
}

/// A signal finds the function value asleep. Nothing is stored then.
#[test]
fn an_update_is_cancelled() {
    let w = World::new();
    let sim = w.sim();
    sim.raise("1", Point::InWait(1), Cancel);
    let end = sim.block_on(w.turn(&sim, w.code.updates));
    assert_eq!(end, TurnEnd::Failed(TurnFailure::Signal(Cancel)));
    assert!(sim.reached_all_points());
    assert_eq!(sim.elapsed(), ms(0));
    at_rest(&sim);
    assert_eq!(w.call(w.code.reads), "a");
}
