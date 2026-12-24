//! Function values that are entered from outside the interpreter: what a chain
//! keeps of its entry while it waits, and those that the program refuses.

use ryo_ir::image::ConstValue;
use ryo_ir::lir::abi::{NativeDecl, NativeParam, ResultShape as Gives, SlotType, ValueOf as Takes};
use ryo_ir::lir::id::{FuncId, TypeId};
use ryo_ir::lir::ty::{Kind, Ret, TyRef};
use ryo_rt::abi::SignalKind::Cancel;
use ryo_rt::abi::testing::TestHost;
use ryo_rt::abi::{
    CallArg, Called, Callee, Completion, NativeCx, NativeFn, NewObj, Owned, Param, ResultShape,
    Status, Value,
};
use ryo_rt::desc::DescId;
use ryo_rt::layout::{Decimal, Scalar, ScalarKind, Slot, Word};
use ryo_rt::region::Region;
use ryo_rt::task::testing::{Point, Sim};
use ryo_rt::task::{TurnEnd, TurnFailure, TurnKind};
use ryo_vm::closure::{Answer, Ask, run as run_closure};
use ryo_vm::native::Record;

use crate::drops::drop_at_each_wait;
use crate::interp_cases::Kit;
use crate::on_task::{RECORDS, Says, Setup, World, begin, kit, native, of_turns, waits};

const REF: Param = Param::new(Slot::REF);

fn text<'r>(cx: &mut NativeCx<'_, 'r>, s: &str) -> Owned<'r> {
    let desc = &cx.descs()[DescId::STR];
    NewObj::byte_string(cx, desc, s.as_bytes()).expect("a text")
}

/// The function value that `f` gives for this text.
fn made<'r>(cx: &mut NativeCx<'_, 'r>, f: &Owned<'r>, s: &str) -> Owned<'r> {
    let s = text(cx, s);
    match cx.call_fn(CallArg::owned(f), &[CallArg::owned(&s)]) {
        Ok(Called::Done(Value::Obj(made))) => made,
        other => panic!("{other:?} is no function value"),
    }
}

native! {
    /// Has a function value made, calls it with a text of its own, and gives up
    /// both while the call waits. Two others of the same sizes are made then,
    /// which take the places.
    LetsGo(&[REF]) -> ResultShape::Void, |cx, args, _out| {
        let f = args.own(0).unwrap();
        let (g, s) = (made(cx, &f, "captured"), text(cx, "argument"));
        let called = cx.call_fn(CallArg::owned(&g), &[CallArg::owned(&s)]);
        let Ok(Called::Waiting(call)) = called else {
            panic!("it does not wait: {called:?}");
        };
        drop((g, s));
        let others = (made(cx, &f, "another1"), text(cx, "another2"));
        cx.wait(Box::pin(async move {
            let resumed = call.wait().await;
            Completion::Finish(Box::new(move |cx, _| {
                let called = cx.resume(resumed);
                drop(others);
                match called {
                    Called::Done(_) => Status::Done,
                    Called::Failed(failure) => cx.fail(failure),
                    Called::Waiting(_) => unreachable!("it waits once"),
                }
            }))
        }))
    }
}

/// Calls `f` with nine arguments of twelve words, among them four texts that
/// nobody else holds, and gives those up while the call waits. Texts of the same
/// sizes are made then, which take their places.
fn lends<'r>(cx: &mut NativeCx<'_, 'r>, f: Owned<'r>, prepared: bool) -> Status {
    let made = |cx: &mut NativeCx<'_, 'r>, all: [&str; 4]| all.map(|s| text(cx, s));
    let own = made(cx, ["north", "to the east", "south of it all", "w"]);
    let [north, east, south, west] = own.each_ref().map(CallArg::owned);
    let scalar = CallArg::scalar;
    let args = [
        north,
        scalar(Scalar::Decimal(Decimal(BIG))),
        CallArg::null(),
        east,
        scalar(Scalar::Int(40)),
        scalar(Scalar::Decimal(Decimal(-BIG))),
        south,
        scalar(Scalar::Int(-7)),
        west,
    ];
    let called = match prepared {
        true => Callee::new(cx, f).unwrap().call(cx, &args),
        false => cx.call_fn(CallArg::owned(&f), &args),
    };
    let Ok(Called::Waiting(call)) = called else {
        panic!("it does not wait: {called:?}");
    };
    drop(own);
    let others = made(cx, ["-----", "-----------", "---------------", "-"]);
    cx.wait(Box::pin(async move {
        let resumed = call.wait().await;
        Completion::Finish(Box::new(move |cx, out| {
            let called = cx.resume(resumed);
            drop(others);
            match called {
                Called::Done(v) => {
                    out.put_value(v).unwrap();
                    Status::Done
                }
                Called::Failed(failure) => cx.fail(failure),
                Called::Waiting(_) => unreachable!("it waits once"),
            }
        }))
    }))
}

/// A `decimal` of which neither word is zero.
const BIG: i128 = (3 << 64) + 5;

native! {
    Lends(&[REF]) -> ResultShape::Value(Slot::scalar(ScalarKind::Int)), |cx, args, _out| {
        lends(cx, args.own(0).unwrap(), false)
    }
}

native! {
    /// The same by a `Callee`, of which nothing is left while the call waits.
    LendsPrepared(&[REF]) -> ResultShape::Value(Slot::scalar(ScalarKind::Int)),
    |cx, args, _out| lends(cx, args.own(0).unwrap(), true)
}

native! {
    /// A function value of the environment of the first one with the function
    /// of the second.
    Mixes(&[REF, REF]) -> ResultShape::Value(Slot::REF), |cx, args, out| {
        let of = |i| args.val(i).unwrap();
        let func = of(1).closure_function().unwrap();
        let desc = cx.descs().get(of(0).desc().id()).unwrap();
        let new = NewObj::closure(cx, desc, func).unwrap();
        out.put(new.finish().unwrap()).unwrap();
        Status::Done
    }
}

native! {
    /// Says whether it is true.
    Tells(&[Param::new(Slot::scalar(ScalarKind::Bool))]) -> ResultShape::Void,
    |cx, args, _out| {
        cx.service::<Says>().unwrap().say(args.bool(0).to_string());
        Status::Done
    }
}

native! {
    /// The same with a number that no function has.
    Unknown(&[REF]) -> ResultShape::Value(Slot::REF), |cx, args, out| {
        let desc = cx.descs().get(args.val(0).unwrap().desc().id()).unwrap();
        let new = NewObj::closure(cx, desc, 1_000).unwrap();
        out.put(new.finish().unwrap()).unwrap();
        Status::Done
    }
}

static OWN: [Record; 6] = [
    Record::new(NativeFn::new::<Tells>("v_tells"), false),
    Record::new(NativeFn::new::<LetsGo>("v_lets_go"), false),
    Record::new(NativeFn::new::<Lends>("v_lends"), false),
    Record::new(NativeFn::new::<LendsPrepared>("v_lends_prepared"), false),
    Record::new(NativeFn::new::<Mixes>("v_mixes"), false),
    Record::new(NativeFn::new::<Unknown>("v_unknown"), false),
];

fn declare(k: &mut Kit, name: &str, params: &[&str], result: Option<&str>) {
    let params = params.iter().map(|t| k.ty_ref(t).ty);
    let params: Vec<_> = params.collect();
    let result = result.map(|t| k.ty_ref(t));
    let decl = NativeDecl {
        symbol: format!("v_{name}").into(),
        params: params
            .into_iter()
            .map(|t| NativeParam::ordinary(Takes::fixed(t)))
            .collect(),
        result: result.map_or(Gives::Void, |t| Gives::Value(SlotType::Fixed(t))),
        waits: false,
    };
    k.native(name, decl);
}

fn world(k: Kit) -> World {
    World::with_records(k, &[&RECORDS, &of_turns(), &OWN])
}

/// A function value that says what it has captured and its argument, after a
/// sleep; its deferred code says them again. Whoever has entered it has no
/// count of either by then.
fn kept() -> World {
    let mut k = kit("kept");
    let str = TyRef::of(TypeId::STR);
    let function = |params: [TyRef; 1], result| Kind::Function {
        params: params.into(),
        result,
    };
    let takes = k.ty("takes", function([str], Ret::Void));
    k.ty("makes", function([str], Ret::Value(TyRef::of(takes))));
    k.env("holds", "$takes", &[("s", "$str")]);
    k.env("makes.env", "$makes", &[]);
    declare(&mut k, "lets_go", &["$makes"], None);
    k.code(
        "fn $reads lambda @4:0 suspending ($holds borrow, $str borrow) -> ()
           r0: ref $holds
           r1: ref $str
           r2: ref $str
           r3: $duration
           r4: own failure
           h0: cleanup b1 r4
         b0:
           r3 = const $ms10
           call_native_wait $sleep, <>, (r3) @4:1 h0
           r2 = field_get r0, .0
           call_native $say, <>, (r2) @4:2 h0
           call_native $say, <>, (r1) @4:3 h0
           return ()
         b1:
           r2 = field_get r0, .0
           call_native $say, <>, (r2) @4:4
           call_native $say, <>, (r1) @4:5
           rethrow r4 @4:6
         fn $makes_it lambda @3:0 direct ($makes.env borrow, $str borrow) -> ($takes)
           r0: ref $makes.env
           r1: ref $str
           r2: own $str
           r3: own $holds
         b0:
           r2 = retain r1
           r3 = new_closure $reads, $holds, (r2)
           return (r3)",
    );
    k.value_of("makes_it", "$makes.env");
    begin(
        &mut k,
        "",
        "r1: ref $makes",
        "b0:
           r1 = const $makes_it_value
           call_native_wait $lets_go, <>, (r1) @2:1
           return ()",
    );
    world(k)
}

#[test]
fn a_chain_keeps_its_entry() {
    let w = kept();
    let out = w.undisturbed();
    assert_eq!(out.end, "nothing");
    assert_eq!(out.said, ["captured", "argument"]);
    assert_eq!((w.waits(), w.left.get()), (waits(2, 0), (0, 0)));

    // The same from its deferred code.
    let sim = w.sim();
    sim.raise("1", Point::InWait(1), Cancel);
    let out = w.run(&sim, &Setup::default());
    assert_eq!(out.end, "signal Cancel");
    assert_eq!(out.said, ["captured", "argument"]);
    assert_eq!(w.left.get(), (0, 0));

    assert_eq!(drop_at_each_wait(&w, &Setup::default(), 100), 1);
}

/// A function value that reads each of nine arguments after a sleep, and again in
/// its deferred code: it says the texts, and that the third one is null; it gives
/// the sum of the numbers. The two decimals have to be `$big` and `$less`.
fn reads_all(native: &str) -> World {
    let mut k = kit("lent");
    let of = |t| TyRef::of(t);
    let null = TyRef::nullable;
    let (int, str, decimal) = (TypeId::INT, TypeId::STR, TypeId::DECIMAL);
    let params = [
        null(str),
        of(decimal),
        null(str),
        of(str),
        null(int),
        of(decimal),
        of(str),
        of(int),
        null(str),
    ];
    let takes = Kind::Function {
        params: params.into(),
        result: Ret::Value(of(int)),
    };
    k.ty("takes", takes);
    k.env("takes.env", "$takes", &[]);
    declare(&mut k, native, &["$takes"], Some("$int"));
    k.constant("big", decimal, ConstValue::Decimal(BIG));
    k.constant("less", decimal, ConstValue::Decimal(-BIG));
    let read = |line: u32, handler: &str| {
        let mut at = 0;
        let mut place = || {
            at += 1;
            format!("@{line}:{at} {handler}")
        };
        [
            format!("r10 = from_nullable r1 {}", place()),
            format!("call_native $say, <>, (r10) {}", place()),
            format!("call_native $say, <>, (r4) {}", place()),
            format!("call_native $say, <>, (r7) {}", place()),
            format!("r10 = from_nullable r9 {}", place()),
            format!("call_native $say, <>, (r10) {}", place()),
            "r11 = is_null r3".into(),
            format!("call_native $tells, <>, (r11) {}", place()),
            "r12 = const $big".into(),
            "r11 = eq r2, r12".into(),
            format!("call_native $tells, <>, (r11) {}", place()),
            "r12 = const $less".into(),
            "r11 = eq r6, r12".into(),
            format!("call_native $tells, <>, (r11) {}", place()),
            format!("r13 = from_nullable r5 {}", place()),
            format!("r13 = call_native $add, <-> $int>, (r13, r8) {}", place()),
        ]
        .join("\n")
    };
    declare(&mut k, "tells", &["$bool"], None);
    k.code(&format!(
        "fn $reads lambda @3:0 suspending ($takes.env borrow, $str? borrow, $decimal borrow, \
         $str? borrow, $str borrow, $int? borrow, $decimal borrow, $str borrow, $int borrow, \
         $str? borrow) -> ($int)
           r0: ref $takes.env
           r1: ref $str?
           r2: $decimal
           r3: ref $str?
           r4: ref $str
           r5: $int?
           r6: $decimal
           r7: ref $str
           r8: $int
           r9: ref $str?
           r10: ref $str
           r11: $bool
           r12: $decimal
           r13: $int
           r14: $duration
           r15: own failure
           h0: cleanup b1 r15
         b0:
           r14 = const $ms10
           call_native_wait $sleep, <>, (r14) @4:1 h0
           {}
           return (r13)
         b1:
           {}
           rethrow r15 @4:2",
        read(5, ""),
        read(6, "")
    ));
    k.value_of("reads", "$takes.env");
    begin(
        &mut k,
        "$int",
        "r1: ref $takes
         r2: $int",
        &format!(
            "b0:
               r1 = const $reads_value
               r2 = call_native_wait ${native}, <-> $int>, (r1) @2:1
               return (r2)"
        ),
    );
    world(k)
}

/// Whatever is lent to a chain is there for as long as it waits, at every place
/// and in every kind of parameter, though the native has given up all of it: when
/// the chain goes on, when its deferred code runs, and when it is dropped.
#[test]
fn a_chain_keeps_all_that_it_was_lent() {
    let all = [
        "north",
        "to the east",
        "south of it all",
        "w",
        "true",
        "true",
        "true",
    ];
    for native in ["lends", "lends_prepared"] {
        let w = reads_all(native);
        let out = w.undisturbed();
        assert_eq!(out.said, all, "{native}: {}", out.end);
        assert_eq!(out.end, "33", "{native}");
        assert_eq!((w.waits(), w.left.get()), (waits(2, 0), (0, 0)), "{native}");

        let sim = w.sim();
        sim.raise("1", Point::InWait(1), Cancel);
        let out = w.run(&sim, &Setup::default());
        assert_eq!(out.said, all, "{native}, cancelled: {}", out.end);
        assert_eq!(out.end, "signal Cancel", "{native}");
        assert_eq!(w.left.get(), (0, 0), "{native}, cancelled");

        assert_eq!(drop_at_each_wait(&w, &Setup::default(), 100), 1, "{native}");
    }
}

/// Safe code can put any number into a function value. Its call from the
/// interpreter and its call from a native fail then, and no frame is made.
#[test]
fn a_function_is_not_for_the_environment() {
    for wrong in ["mixes", "unknown"] {
        for call in [
            "r5 = call_value r4, () @2:3",
            "r5 = call_native $call, <-> $int>, (r4) @2:3",
        ] {
            let mut k = kit("wrong");
            k.env("holds", "$gives_int", &[("n", "$int")]);
            declare(
                &mut k,
                "mixes",
                &["$gives_int", "$gives_int"],
                Some("$gives_int"),
            );
            declare(&mut k, "unknown", &["$gives_int"], Some("$gives_int"));
            // Entered with an environment that has captured nothing, the
            // second one would read what is not there.
            k.code(
                "fn $five lambda @3:0 direct ($gives_int.env borrow) -> ($int)
                   r0: ref $gives_int.env
                   r1: $int
                 b0:
                   r1 = const $5
                   return (r1)
                 fn $held lambda @4:0 direct ($holds borrow) -> ($int)
                   r0: ref $holds
                   r1: $int
                 b0:
                   r1 = field_get r0, .0
                   return (r1)",
            );
            k.value_of("five", "$gives_int.env");
            let second = if wrong == "mixes" { "r1, r3" } else { "r1" };
            begin(
                &mut k,
                "$int",
                "r1: ref $gives_int
                 r2: $int
                 r3: own $holds
                 r4: own $gives_int
                 r5: $int",
                &format!(
                    "b0:
                       r1 = const $five_value
                       r2 = const $4
                       r3 = new_closure $held, $holds, (r2)
                       r4 = call_native ${wrong}, <-> $gives_int>, ({second}) @2:2
                       {call}
                       release r4
                       release r3
                       return (r5)"
                ),
            );
            let w = world(k);
            let out = w.undisturbed();
            assert!(
                out.end.starts_with("fault internal"),
                "{wrong}: {}",
                out.end
            );
            assert!(out.end.contains("not for it"), "{wrong}: {}", out.end);
            assert_eq!(out.traces.len(), 1, "{:?}", out.traces);
            assert!(out.traces[0].contains(" at it:2:3"), "{:?}", out.traces);
            assert_eq!(w.left.get(), (0, 0), "{wrong}");
        }
    }
}

/// A program whose `it` gives this number.
fn gives(n: i64) -> World {
    let mut k = kit("gives");
    begin(
        &mut k,
        "$int",
        "r1: $int",
        &format!("b0:\n r1 = const ${n}\n return (r1)"),
    );
    world(k)
}

/// Two loads of one image are two programs: the objects of one are of no type
/// of the other, though all numbers are the same.
#[test]
fn a_value_of_another_program() {
    let (a, b) = (gives(5), gives(5));
    let run = |sim: &Sim, of: &World| {
        let start = of.entry();
        let turn = sim.runtime().turn(TurnKind::Test);
        sim.block_on(turn.run([start], async |task, [start]| {
            let ended = task.call(&start, Vec::new()).await;
            assert_eq!(task.words().depth.get(), 0);
            ended.map(|_| ())
        }))
    };
    let fails = |end, with: &str| match end {
        TurnEnd::Failed(TurnFailure::Fault(f)) => {
            assert_eq!(f.kind.name(), "internal");
            assert!(f.message.contains(with), "{}", f.message);
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(run(&a.sim(), &a), TurnEnd::Value(()));
    // The runtime refuses it before the back end is asked,
    fails(run(&a.sim(), &b), "does not fit its function");
    // and so does the back end, which cannot know who asks.
    let region = Region::new();
    let mut host = TestHost::over(&region, a.loaded.descs());
    let mut cx = NativeCx::new(&mut host);
    for (of, known) in [(&a, true), (&b, false)] {
        let callee = of.entry();
        let ask = Ask::Enter {
            callee: callee.val(),
        };
        // SAFETY: this question has no words.
        match unsafe { run_closure(&mut cx, a.loaded.image(), ask) } {
            Ok(Answer::Enter(_)) => assert!(known),
            Err(fault) => assert!(!known && fault.message.contains("a value of another program")),
            other => panic!("{other:?}"),
        }
    }

    // The back end of one, in a runtime with the table of the other.
    let sim = Sim::builder(b.loaded.descs().clone(), a.vm.clone()).build();
    fails(run(&sim, &b), "a task of another program");
}

/// What was given to be captured is given up when no function value is made.
#[test]
fn a_function_value_is_not_made() {
    let mut k = kit("not made");
    k.env("two", "$gives_none", &[("a", "$str"), ("b", "$str")]);
    let two = k.ty_ref("$two").ty;
    k.code(
        "fn $for_two lambda @3:0 direct ($two borrow) -> ()
           r0: ref $two
         b0:
           return ()",
    );
    let right = k.func("for_two");
    begin(&mut k, "", "", "b0:\n return ()");
    let w = world(k);
    let image = w.loaded.image();
    let region = Region::new();
    let mut host = TestHost::over(&region, w.loaded.descs());
    let mut cx = NativeCx::new(&mut host);
    let mut make = |func, ty| {
        let captures = ["a", "b"].map(|s| Word::from_ptr(text(&mut cx, s).into_raw().as_ptr()));
        let ask = Ask::New {
            func,
            ty,
            captures: &captures,
        };
        // SAFETY: they are two texts, as `two` captures them, each with its
        // count.
        unsafe { run_closure(&mut cx, image, ask) }
    };
    match make(right, two) {
        Ok(Answer::Made(f)) => assert_eq!(f.val().closure_function(), Some(right.0)),
        other => panic!("{other:?}"),
    }
    assert_eq!(region.stats().live(), 0);
    // A function of another environment, and none.
    let entry = FuncId(right.0 + 1);
    for func in [entry, FuncId(1_000)] {
        let fault = make(func, two).expect_err("it is not made");
        assert_eq!(fault.kind.name(), "internal");
        assert_eq!(region.stats().live(), 0);
    }
    // No environment at all: nobody knows then what the words are, so the texts
    // stay as long as the region.
    for (n, ty) in [(1, TypeId(1_000)), (2, TypeId::STR)] {
        let fault = make(right, ty).expect_err("it is not made");
        assert_eq!(fault.kind.name(), "internal");
        assert_eq!(region.stats().live(), 2 * n);
    }
}
