//! Atoms: the state that the turns of one process share (§11.7), and `sleep`.

mod task_support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use ryo_rt::abi::{
    CallArg, CallTypes, Called, Completion, Failure, FaultKind, Native, NativeCx, NewObj, Owned,
    Results, Status, Value,
};
use ryo_rt::atom::natives::{Get, Make, Set, Sleep, Update};
use ryo_rt::atom::{self, Atoms};
use ryo_rt::desc::{DescId, DescTable, FieldDecl, Kind, Ret, TyRef};
use ryo_rt::layout::{Duration, Scalar};
use ryo_rt::task::testing::{Given, Point, Program, Sim};
use ryo_rt::task::{Task, TurnEnd, TurnKind, parallel};
use task_support::{ended, faulted, int, ms, nothing_is_left};

/// The types of the tests' image.
#[derive(Clone, Copy)]
struct Ids {
    /// `Atom<int>`, `Atom<str>`, `Atom<int?>`; one type at run time each.
    atom: DescId,
    /// `(int) -> int` and `(str) -> str`, as values that capture nothing.
    on_int: DescId,
    on_str: DescId,
    /// `() -> int`.
    block: DescId,
    /// A type of the same class that is none of ours.
    other: DescId,
    /// A handle, which is no data.
    stream: DescId,
}

fn table() -> (Arc<DescTable>, Ids) {
    let mut b = DescTable::builder();
    let class = atom::CLASS;
    let atom = b.add("Atom", Kind::Opaque { class });
    b.set_hooks(atom, &atom::HOOKS).unwrap();
    let mut closure = |name: &str, params: Vec<TyRef>, result| {
        let function = b.add(
            name,
            Kind::Function {
                params: params.into(),
                result: Ret::Value(result),
            },
        );
        let captures: Box<[FieldDecl]> = Box::new([]);
        b.add(name, Kind::Closure { function, captures })
    };
    let (int, text) = (TyRef::of(DescId::INT), TyRef::of(DescId::STR));
    let on_int = closure("(int) -> int", vec![int], int);
    let on_str = closure("(str) -> str", vec![text], text);
    let block = closure("() -> int", vec![], int);
    let other = b.add("Other", Kind::Opaque { class });
    let stream = b.add("stream<int>", Kind::Stream { item: int });
    let ids = Ids {
        atom,
        on_int,
        on_str,
        block,
        other,
        stream,
    };
    (Arc::new(b.build().unwrap()), ids)
}

struct World {
    program: Rc<Program>,
    atoms: Atoms,
    ids: Ids,
}

impl World {
    fn new() -> World {
        let (descs, ids) = table();
        World {
            program: Rc::new(Program::new(descs.clone())),
            atoms: Atoms::new(descs),
            ids,
        }
    }

    fn sim(&self) -> Sim {
        let atoms = self.atoms.clone();
        Sim::of_program(self.program.clone())
            .runtime(|r| r.service(atoms))
            .build()
    }

    /// Runs `body` in a turn that ends well and leaves nothing behind.
    fn run<T>(&self, body: impl for<'r> AsyncFnOnce(Task<'r>, Ids) -> T) -> T {
        let (sim, ids) = (self.sim(), self.ids);
        let turn = sim
            .runtime()
            .turn(TurnKind::Test)
            .run([], async |task: Task<'_>, []| {
                let given = body(task.clone(), ids).await;
                assert_eq!(task.region().stats().live(), 0, "every count is given back");
                Ok(given)
            });
        let TurnEnd::Value(given) = sim.block_on(turn) else {
            panic!("the turn has failed");
        };
        nothing_is_left(&sim);
        given
    }
}

const INT: Ret = Ret::Value(TyRef::of(DescId::INT));
const STR: Ret = Ret::Value(TyRef::of(DescId::STR));

fn number(n: i64) -> Value<'static> {
    Value::Scalar(Scalar::Int(n))
}

fn text<'r>(cx: &mut NativeCx<'_, 'r>, s: &str) -> Value<'r> {
    let desc = &cx.descs()[DescId::STR];
    Value::Obj(NewObj::byte_string(cx, desc, s.as_bytes()).unwrap())
}

fn shown(v: &Value<'_>) -> String {
    match v {
        Value::Obj(o) => o.val().str().unwrap().to_owned(),
        other => format!("{other:?}"),
    }
}

/// Calls a native, all the way.
async fn call<'r, N: Native>(
    task: &Task<'r>,
    args: &[&Value<'r>],
    of: Ret,
    result: Option<DescId>,
) -> Result<Value<'r>, Failure<'r>> {
    let arg = [of];
    let types = result.map_or(CallTypes::new(&arg), |r| {
        CallTypes::new(&arg).with_result(r)
    });
    let args: Vec<_> = args.iter().map(|v| CallArg::value(v)).collect();
    let mut called = task.with_cx(|cx| cx.call_native_with::<N>(&args, types).unwrap());
    loop {
        match called {
            Called::Done(v) => return Ok(v),
            Called::Failed(failure) => return Err(failure),
            Called::Waiting(call) => {
                let resumed = call.wait().await;
                called = task.with_cx(|cx| cx.resume(resumed));
            }
        }
    }
}

async fn make<'r>(task: &Task<'r>, ids: Ids, v: Value<'r>, of: Ret) -> Value<'r> {
    let atom = call::<Make>(task, &[&v], of, Some(ids.atom)).await;
    atom.unwrap()
}

async fn get<'r>(task: &Task<'r>, atom: &Value<'r>, of: Ret) -> Value<'r> {
    call::<Get>(task, &[atom], of, None).await.unwrap()
}

async fn set<'r>(task: &Task<'r>, atom: &Value<'r>, v: Value<'r>, of: Ret) {
    let nothing = call::<Set>(task, &[atom, &v], of, None).await.unwrap();
    assert!(matches!(nothing, Value::Void));
}

fn fault(ended: Result<Value<'_>, Failure<'_>>) -> FaultKind {
    match ended {
        Err(Failure::Fault(fault)) => fault.kind,
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_atom_holds_what_it_was_given_last() {
    let w = World::new();
    w.run(async |task, ids| {
        let counter = make(&task, ids, number(1), INT).await;
        assert_eq!(int(&get(&task, &counter, INT).await), 1);
        set(&task, &counter, number(5), INT).await;
        assert_eq!(int(&get(&task, &counter, INT).await), 5);

        let v = task.with_cx(|cx| text(cx, "first"));
        let name = make(&task, ids, v, STR).await;
        assert_eq!(shown(&get(&task, &name, STR).await), "first");
        let v = task.with_cx(|cx| text(cx, "second"));
        set(&task, &name, v, STR).await;
        assert_eq!(shown(&get(&task, &name, STR).await), "second");
        assert_eq!(int(&get(&task, &counter, INT).await), 5, "one of its own");

        let maybe = Ret::Value(TyRef::nullable(DescId::STR));
        let nothing = make(&task, ids, Value::Null, maybe).await;
        assert!(matches!(get(&task, &nothing, maybe).await, Value::Null));
    });
    assert_eq!(w.atoms.len(), 3);
    assert!(!w.atoms.is_empty());
}

/// It is read by turns whose regions come and go.
#[test]
fn a_value_outlives_the_turn_that_stored_it() {
    let w = World::new();
    let sim = w.sim();
    let ids = w.ids;
    let turn = sim
        .runtime()
        .turn(TurnKind::Test)
        .run([], async move |task: Task<'_>, []| {
            let first = task.with_cx(|cx| text(cx, "first"));
            let atom = make(&task, ids, first, STR).await;
            for n in 0..3 {
                let Value::Obj(atom) = &atom else { panic!() };
                let turn = task.inner_turn(TurnKind::Request);
                let turn = turn.run([atom.clone()], async |task: Task<'_>, [atom]| {
                    let atom = Value::Obj(atom);
                    let seen = shown(&get(&task, &atom, STR).await);
                    let next = task.with_cx(|cx| text(cx, &format!("{seen}, {n}")));
                    set(&task, &atom, next, STR).await;
                    Ok(())
                });
                assert_eq!(turn.await, TurnEnd::Value(()));
            }
            Ok(shown(&get(&task, &atom, STR).await))
        });
    assert_eq!(sim.block_on(turn), TurnEnd::Value("first, 0, 1, 2".into()));
}

/// Runs `f` as the function of an `update` of an atom that holds 1, and gives
/// how that ended and what the atom held then.
fn updating(
    w: &World,
    f: impl for<'c, 'o, 'r> Fn(&mut NativeCx<'c, 'r>, Given<'r>, &mut Results<'o, 'r>) -> Status
    + 'static,
) -> (String, i64) {
    let function = w.program.function(f);
    let program = w.program.clone();
    w.run(async move |task, ids| {
        let atom = make(&task, ids, number(1), INT).await;
        let f = task.with_cx(|cx| program.value(cx, ids.on_int, function));
        let ended = call::<Update>(&task, &[&atom, &Value::Obj(f)], INT, None).await;
        let ended = match &ended {
            Ok(v) => format!("gives {}", int(v)),
            Err(failure) => format!("{failure:?}"),
        };
        (ended, int(&get(&task, &atom, INT).await))
    })
}

#[test]
fn an_update_yields_the_new_value() {
    let w = World::new();
    let ended = updating(&w, |_, given, out| {
        out.put_int(given.int(0) + 1).unwrap();
        Status::Done
    });
    assert_eq!(ended, ("gives 2".into(), 2));
}

#[test]
fn an_update_whose_function_waits() {
    let w = World::new();
    let ended = updating(&w, |cx, given, _| {
        let nap = cx.task().unwrap().sleep(ms(10));
        cx.wait(Box::pin(async move {
            nap.await;
            Completion::Finish(Box::new(move |_, out| {
                out.put_int(given.int(0) + 1).unwrap();
                Status::Done
            }))
        }))
    });
    assert_eq!(ended, ("gives 2".into(), 2));
}

#[test]
fn an_update_whose_function_fails_stores_nothing() {
    let w = World::new();
    let ended = updating(&w, |cx, _, _| cx.fault(FaultKind::Overflow, "too much"));
    assert!(ended.0.contains("Overflow"), "{}", ended.0);
    assert_eq!(ended.1, 1);
    let ended = updating(&w, |cx, _, _| {
        let nap = cx.task().unwrap().sleep(ms(10));
        cx.wait(Box::pin(async move {
            nap.await;
            Completion::Finish(Box::new(|cx, _| cx.fault(FaultKind::Overflow, "too much")))
        }))
    });
    assert!(ended.0.contains("Overflow"), "{}", ended.0);
    assert_eq!(ended.1, 1);
}

#[test]
fn an_update_whose_function_panics_stores_nothing() {
    for waits in [false, true] {
        let w = World::new();
        let ended = updating(&w, move |cx, _, _| {
            if !waits {
                panic!("in the function");
            }
            let nap = cx.task().unwrap().sleep(ms(10));
            cx.wait(Box::pin(async move {
                nap.await;
                panic!("in the function")
            }))
        });
        assert!(ended.0.contains("in the function"), "{}", ended.0);
        assert_eq!(ended.1, 1);
    }
}

/// The compiler lets no function do so, whose `update` would never end: what
/// it stores makes the function run again.
#[test]
fn a_function_that_stores_in_its_own_atom_is_stopped() {
    // The function knows the atom, the only one there is, by its number.
    fn stores<'r>(cx: &mut NativeCx<'_, 'r>, ids: Ids, update: Option<Owned<'r>>) -> Failure<'r> {
        let atom = atom_object(cx.task().unwrap(), ids, 0);
        let (atom, seven) = (CallArg::owned(&atom), number(7));
        let arg = [INT];
        let types = CallTypes::new(&arg);
        let called = match &update {
            Some(f) => cx.call_native_with::<Update>(&[atom, CallArg::owned(f)], types),
            None => cx.call_native_with::<Set>(&[atom, CallArg::value(&seven)], types),
        };
        match called.unwrap() {
            Called::Failed(failure) => failure,
            other => panic!("{other:?}"),
        }
    }
    for (updates, waits) in [(false, false), (false, true), (true, false), (true, true)] {
        let w = World::new();
        let (ids, runs) = (w.ids, Rc::new(Cell::new(0)));
        let count = runs.clone();
        let ended = updating(&w, move |cx, given, _| {
            count.set(count.get() + 1);
            let update = updates.then(|| given.function.clone());
            if !waits {
                let failure = stores(cx, ids, update);
                return cx.fail(failure);
            }
            let nap = cx.task().unwrap().sleep(ms(10));
            cx.wait(Box::pin(async move {
                nap.await;
                Completion::Finish(Box::new(move |cx, _| {
                    let failure = stores(cx, ids, update);
                    cx.fail(failure)
                }))
            }))
        });
        assert!(ended.0.contains("Internal"), "{}", ended.0);
        assert_eq!((ended.1, runs.get()), (1, 1), "nothing is stored");
        // The atom is free again.
        w.run(async |task, ids| {
            let atom = Value::Obj(atom_object(&task, ids, 0));
            set(&task, &atom, number(3), INT).await;
            assert_eq!(int(&get(&task, &atom, INT).await), 3);
        });
    }
}

/// A branch that the function starts is a part of it.
#[test]
fn a_branch_of_a_function_that_stores_in_its_atom_is_stopped() {
    let w = World::new();
    let ids = w.ids;
    let stores = w.program.function(move |cx, _, _| {
        let atom = atom_object(cx.task().unwrap(), ids, 0);
        let (atom, seven) = (CallArg::owned(&atom), number(7));
        let arg = [INT];
        let args = [atom, CallArg::value(&seven)];
        let called = cx.call_native_with::<Set>(&args, CallTypes::new(&arg));
        let Called::Failed(failure) = called.unwrap() else {
            panic!("it has stored");
        };
        cx.fail(failure)
    });
    // The program holds its functions.
    let program = Rc::downgrade(&w.program);
    let ended = updating(&w, move |cx, _, out| {
        let branch = program.upgrade().unwrap().value(cx, ids.block, stores);
        parallel(cx, out, vec![branch], |_, _, _| panic!("it has failed"))
    });
    assert!(ended.0.contains("same atom"), "{}", ended.0);
    assert_eq!(ended.1, 1);
}

/// Another service has atoms of its own, whatever their numbers.
#[test]
fn a_function_stores_in_an_atom_of_another_service() {
    let w = World::new();
    let ids = w.ids;
    let others = Atoms::new(w.program.descs().clone());
    let ended = updating(&w, move |cx, given, _| {
        let turn = cx.task().unwrap().inner_turn(TurnKind::Test);
        let turn = turn.service(others.clone());
        let turn = turn.run([], async move |task: Task<'_>, []| {
            let atom = make(&task, ids, number(1), INT).await;
            set(&task, &atom, number(5), INT).await;
            Ok(int(&get(&task, &atom, INT).await))
        });
        let n = given.int(0);
        cx.wait(Box::pin(async move {
            assert_eq!(turn.await, TurnEnd::Value(5));
            Completion::Ready(number(n + 1))
        }))
    });
    assert_eq!(ended, ("gives 2".into(), 2));
}

/// Its function runs again with the value of that moment when somebody else
/// has stored meanwhile.
#[test]
fn an_update_calls_its_function_again_when_another_has_stored() {
    let w = World::new();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let atom_of = Rc::new(Cell::new(true));
    let log = seen.clone();
    // The first run sleeps, and another task sets the atom meanwhile.
    let slow = w.program.function(move |cx, given, out| {
        log.borrow_mut().push(given.int(0));
        if !atom_of.replace(false) {
            out.put_int(given.int(0) * 10).unwrap();
            return Status::Done;
        }
        let nap = cx.task().unwrap().sleep(ms(10));
        cx.wait(Box::pin(async move {
            nap.await;
            Completion::Finish(Box::new(move |_, out| {
                out.put_int(given.int(0) * 10).unwrap();
                Status::Done
            }))
        }))
    });
    let program = w.program.clone();
    let (given, held) = w.run(async move |task, ids| {
        let atom = make(&task, ids, number(1), INT).await;
        let again = task.continuation().start({
            let atom = match &atom {
                Value::Obj(atom) => atom.clone(),
                _ => panic!(),
            };
            |task| async move {
                task.sleep(ms(5)).await;
                set(&task, &Value::Obj(atom), number(7), INT).await;
                Ok(())
            }
        });
        let f = task.with_cx(|cx| program.value(cx, ids.on_int, slow));
        let given = call::<Update>(&task, &[&atom, &Value::Obj(f)], INT, None).await;
        again.ended().await;
        (int(&given.unwrap()), int(&get(&task, &atom, INT).await))
    });
    assert_eq!((given, held), (70, 70));
    assert_eq!(*seen.borrow(), [1, 7]);
}

/// Several threads, each with a region and an executor of its own.
#[test]
fn no_update_of_several_threads_is_lost() {
    let (threads, times) = if cfg!(miri) { (3, 8) } else { (4, 400) };
    let (descs, ids) = table();
    let atoms = Atoms::new(descs.clone());
    let world = |atoms: &Atoms| World {
        program: Rc::new(Program::new(descs.clone())),
        atoms: atoms.clone(),
        ids,
    };
    // The numbers of the atoms are those of the order in which they are made.
    world(&atoms).run(async |task, ids| {
        make(&task, ids, number(0), INT).await;
        let start = task.with_cx(|cx| text(cx, ""));
        make(&task, ids, start, STR).await;
    });
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let w = world(&atoms);
                let add = w.program.function(|_, given, out| {
                    out.put_int(given.int(0) + 1).unwrap();
                    Status::Done
                });
                let longer = w.program.function(|cx, given, out| {
                    let next = text(cx, &format!("{}x", shown(&given.args[0])));
                    out.put_value(next).unwrap();
                    Status::Done
                });
                let program = w.program.clone();
                w.run(async move |task, ids| {
                    let [count, name] = [0, 1].map(|n| Value::Obj(atom_object(&task, ids, n)));
                    let value = |ty, f| Value::Obj(task.with_cx(|cx| program.value(cx, ty, f)));
                    let add = value(ids.on_int, add);
                    let longer = value(ids.on_str, longer);
                    for _ in 0..times {
                        call::<Update>(&task, &[&count, &add], INT, None)
                            .await
                            .unwrap();
                        call::<Update>(&task, &[&name, &longer], STR, None)
                            .await
                            .unwrap();
                        assert!(shown(&get(&task, &name, STR).await).starts_with('x'));
                    }
                });
            });
        }
    });
    world(&atoms).run(async |task, ids| {
        let [count, name] = [0, 1].map(|n| Value::Obj(atom_object(&task, ids, n)));
        assert_eq!(int(&get(&task, &count, INT).await), threads * times);
        let name = shown(&get(&task, &name, STR).await);
        assert_eq!(name.len() as i64, threads * times);
    });
}

/// The object that stands for the atom of this number, as a worker has it that
/// was given the values of the top-level `let`s.
fn atom_object<'r>(task: &Task<'r>, ids: Ids, number: u32) -> Owned<'r> {
    task.with_cx(|cx| {
        let desc = &cx.descs()[ids.atom];
        let mut body = ryo_rt::abi::NewBody::new(cx, desc, 0, 4).unwrap();
        body.bytes_mut().copy_from_slice(&number.to_le_bytes());
        body.finish()
    })
}

/// Each object that an atom holds keeps the table of its types.
#[test]
fn a_value_that_was_replaced_is_freed() {
    let w = World::new();
    let descs = w.program.descs().clone();
    let before = Arc::strong_count(&descs);
    let times = if cfg!(miri) { 20 } else { 1_000 };
    w.run(async |task, ids| {
        let start = task.with_cx(|cx| text(cx, "start"));
        let atom = make(&task, ids, start, STR).await;
        for n in 0..times {
            let next = task.with_cx(|cx| text(cx, &format!("{n}")));
            set(&task, &atom, next, STR).await;
        }
    });
    assert_eq!(Arc::strong_count(&descs), before + 1);
    drop(w);
    assert_eq!(Arc::strong_count(&descs), 1);
}

#[test]
fn what_is_no_atom_or_of_another_image_is_a_fault() {
    let w = World::new();
    w.run(async |task, ids| {
        let atom = make(&task, ids, number(1), INT).await;
        // A type of the same class with other hooks, or none.
        let made = call::<Make>(&task, &[&number(1)], INT, Some(ids.other)).await;
        assert_eq!(fault(made), FaultKind::Internal);
        let made = call::<Make>(&task, &[&number(1)], INT, None).await;
        assert_eq!(fault(made), FaultKind::Internal);
        // A number that nobody has.
        let none = Value::Obj(atom_object(&task, ids, 9));
        let got = call::<Get>(&task, &[&none], INT, None).await;
        assert_eq!(fault(got), FaultKind::Internal);
        drop(atom);
    });

    // The atoms of one image with a turn of another.
    let (one, other) = (World::new(), World::new());
    let mixed = World {
        atoms: other.atoms.clone(),
        ..one
    };
    mixed.run(async |task, ids| {
        let made = call::<Make>(&task, &[&number(1)], INT, Some(ids.atom)).await;
        assert_eq!(fault(made), FaultKind::Internal);
    });
    assert!(other.atoms.is_empty());

    // A turn without atoms.
    let sim = Sim::new(mixed.program.clone());
    let ids = mixed.ids;
    let turn = sim
        .runtime()
        .turn(TurnKind::Test)
        .run([], async |task: Task<'_>, []| {
            let made = call::<Make>(&task, &[&number(1)], INT, Some(ids.atom)).await;
            Ok(fault(made))
        });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(FaultKind::Internal));
}

/// The type checker allows no such `T`. Nothing is stored all the same.
#[test]
fn an_atom_holds_no_handle() {
    struct Socket;
    impl ryo_rt::handle::Resource for Socket {
        fn close(self: Box<Self>) {}
    }
    let w = World::new();
    w.run(async |task, ids| {
        let stream = Ret::Value(TyRef::of(ids.stream));
        let host = ryo_rt::region::RegionHost::new(task.region(), task.descs());
        let desc = &task.descs()[ids.stream];
        let handle = ryo_rt::handle::new_object(&host, desc, Box::new(Socket)).unwrap();
        let made = call::<Make>(&task, &[&Value::Obj(handle)], stream, Some(ids.atom)).await;
        assert_eq!(fault(made), FaultKind::Internal);
    });
    assert!(w.atoms.is_empty());
}

#[test]
fn the_records_have_the_symbols_of_the_signatures() {
    let mut symbols: Vec<_> = atom::FUNCTIONS.iter().map(|f| f.symbol()).collect();
    symbols.extend(atom::TYPES.iter().map(|t| t.symbol()));
    symbols.sort_unstable();
    let written = [
        include_str!("../../../std/sig/core/turns.sig"),
        include_str!("../../../std/sig/app/turns_app.sig"),
    ];
    let mut expected: Vec<_> = written
        .iter()
        .flat_map(|s| s.lines())
        .filter_map(|l| l.trim().strip_prefix("native "))
        .collect();
    expected.sort_unstable();
    assert_eq!(symbols, expected);
}

// ── `sleep` ────────────────────────────────────────────────────────────────

fn sleeping(
    micros: i64,
) -> impl for<'c, 'o, 'r> Fn(&mut NativeCx<'c, 'r>, Given<'r>, &mut Results<'o, 'r>) -> Status {
    move |cx, _, out| {
        out.put_int(0).unwrap();
        let d = CallArg::scalar(Scalar::Duration(Duration(micros)));
        let called = cx.call_native::<Sleep>(&[d], None).unwrap();
        slept(cx, called, out)
    }
}

fn slept<'r>(cx: &mut NativeCx<'_, 'r>, called: Called<'r>, out: &mut Results<'_, 'r>) -> Status {
    match called {
        Called::Done(v) => {
            assert!(matches!(v, Value::Void));
            out.put_int(0).unwrap();
            Status::Done
        }
        Called::Failed(failure) => cx.fail(failure),
        Called::Waiting(call) => cx.wait(Box::pin(async move {
            let resumed = call.wait().await;
            Completion::Finish(Box::new(|cx, out| {
                let called = cx.resume(resumed);
                slept(cx, called, out)
            }))
        })),
    }
}

fn sleep_for(micros: i64) -> (TurnEnd<i64>, std::time::Duration, u32) {
    let w = World::new();
    let f = w.program.function(sleeping(micros));
    let (sim, program, block) = (w.sim(), w.program.clone(), w.ids.block);
    let turn = sim
        .runtime()
        .turn(TurnKind::Test)
        .run([], async |task: Task<'_>, []| {
            let f = task.with_cx(|cx| program.value(cx, block, f));
            task.call(&f, vec![]).await.map(|v| int(&v))
        });
    let end = sim.block_on(turn);
    nothing_is_left(&sim);
    (end, sim.elapsed(), sim.counts("1").0)
}

#[test]
fn a_sleep_lets_time_pass() {
    assert_eq!(sleep_for(1_500), (TurnEnd::Value(0), ms(1) * 3 / 2, 1));
}

/// *Interim:* one of zero suspends once, and a negative one is a fault.
#[test]
fn a_sleep_of_zero_suspends_and_a_negative_one_is_a_fault() {
    assert_eq!(sleep_for(0), (TurnEnd::Value(0), ms(0), 1));
    for micros in [-1, i64::MIN] {
        let (end, elapsed, waits) = sleep_for(micros);
        assert_eq!(faulted(&end).kind, FaultKind::Refinement);
        assert_eq!((elapsed, waits), (ms(0), 0));
    }
}

#[test]
fn a_signal_ends_a_sleep() {
    let w = World::new();
    let f = w.program.function(sleeping(i64::MAX));
    let (sim, program, block) = (w.sim(), w.program.clone(), w.ids.block);
    sim.raise("1", Point::InWait(1), ryo_rt::abi::SignalKind::Cancel);
    let turn = sim
        .runtime()
        .turn(TurnKind::Test)
        .run([], async |task: Task<'_>, []| {
            let f = task.with_cx(|cx| program.value(cx, block, f));
            task.call(&f, vec![]).await.map(|v| int(&v))
        });
    assert_eq!(sim.block_on(turn), ended(ryo_rt::abi::SignalKind::Cancel));
    nothing_is_left(&sim);
}
