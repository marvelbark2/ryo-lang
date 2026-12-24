//! The limit of frames (§1.4) where each of them is of a chain of its own, below
//! a native that has called a function value: the only calls that take room on
//! the stack of the thread.

use std::hint::black_box;

use ryo_ir::lir::abi::{NativeDecl, NativeParam, ResultShape as Gives, SlotType, ValueOf as Takes};
use ryo_ir::lir::id::TypeId;
use ryo_ir::lir::ty::TyRef;
use ryo_rt::abi::{
    CallArg, Called, Completion, NativeCx, NativeFn, Param, ResultShape, Results, Status,
};
use ryo_rt::layout::{ScalarKind, Slot};
use ryo_rt::signal::MAX_DEPTH;
use ryo_rt::task::STACK_SIZE;
use ryo_vm::native::Record;

use crate::interp_cases::Kit;
use crate::on_task::{
    Out, RECORDS, Setup, World, begin, given_up, kit, native, of_turns, stack_of, waits,
};

/// The frames that the task has before: none, but for Miri, which cannot make
/// 2,000 in the time that it has.
const OTHERS: u64 = if cfg!(miri) { MAX_DEPTH - 12 } else { 0 };

/// The most frames that a turn can have here.
const MOST: u64 = MAX_DEPTH - OTHERS;

/// What a level may take of the stack: a frame, the entry of its chain, and a
/// small native that calls the next one.
const LEVEL: usize = if cfg!(debug_assertions) {
    28_000
} else {
    8_000
};

/// What is reckoned for a native itself.
const NATIVE: usize = 4 << 10;

fn go_on<'r>(cx: &mut NativeCx<'_, 'r>, out: &mut Results<'_, 'r>, called: Called<'r>) -> Status {
    match called {
        Called::Done(v) => {
            out.put_value(v).unwrap();
            Status::Done
        }
        Called::Failed(failure) => cx.fail(failure),
        Called::Waiting(call) => cx.wait(Box::pin(async move {
            let resumed = call.wait().await;
            Completion::Finish(Box::new(move |cx, out| {
                let called = cx.resume(resumed);
                go_on(cx, out, called)
            }))
        })),
    }
}

native! {
    /// Gives what a function value gives, with as much on the stack as a native
    /// may have.
    Wide(&[Param::new(Slot::REF)]) -> ResultShape::Value(Slot::scalar(ScalarKind::Int)),
    |cx, args, out| {
        let buffer = [args.len() as u8; NATIVE];
        black_box(&buffer);
        let f = args.own(0).unwrap();
        let called = cx.call_fn(CallArg::owned(&f), &[]).unwrap();
        let status = go_on(cx, out, called);
        black_box(&buffer);
        status
    }
}

static WIDE: [Record; 1] = [Record::new(NativeFn::new::<Wide>("d_wide"), false)];

/// `it` and `frames - 1` calls of a function value, each through this native
/// from the one before. The last one does `bottom`, and gives 0; each of the
/// others adds 1.
fn levels(frames: u64, native: &str, bottom: &str) -> World {
    let mut k: Kit = kit("levels");
    k.env("level", "$gives_int", &[("n", "$int")]);
    let gives_int = k.ty_ref("$gives_int").ty;
    let decl = NativeDecl {
        symbol: "d_wide".into(),
        params: [NativeParam::ordinary(Takes::fixed(gives_int))].into(),
        result: Gives::Value(SlotType::Fixed(TyRef::of(TypeId::INT))),
        waits: false,
    };
    k.native("wide", decl);
    k.code(&format!(
        "fn $down lambda @3:0 suspending ($level borrow) -> ($int)
           r0: ref $level
           r1: $int
           r2: $int
           r3: $bool
           r4: own $level
           r5: $int
           r6: $duration
         b0:
           r1 = field_get r0, .0
           r2 = const $0
           r3 = lt r2, r1
           branch r3, b1, b2
         b1:
           r5 = const $1
           r1 = int_sub r1, r5 @3:1
           r4 = new_closure $down, $level, (r1)
           r2 = call_native_wait ${native}, <-> $int>, (r4) @3:2
           release r4
           r2 = int_add r2, r5 @3:3
           return (r2)
         b2:
           call_native $stack, <>, () @3:4
           {bottom}
           return (r2)"
    ));
    begin(
        &mut k,
        "$int",
        "r1: $int
         r2: own $level",
        &format!(
            "b0:
               r1 = const ${}
               r2 = new_closure $down, $level, (r1)
               r1 = call_value r2, () @2:1
               release r2
               return (r1)",
            frames as i64 - 2
        ),
    );
    World::with_records(k, &[&RECORDS, &of_turns(), &WIDE])
}

const ASLEEP: &str = "r6 = const $ms10
    call_native_wait $sleep, <>, (r6) @3:5
    call_native $stack, <>, () @3:6";

/// Runs `f` on a thread as those of the workers.
fn on_a_worker<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let thread = std::thread::Builder::new().stack_size(STACK_SIZE).spawn(f);
    thread.expect("a thread").join().expect("no panic")
}

fn setup() -> Setup {
    Setup {
        frames: OTHERS,
        ..Setup::default()
    }
}

/// Runs the levels, and gives what a level has taken of the stack.
fn play(frames: u64, native: &'static str, bottom: &'static str) -> (Out, usize) {
    on_a_worker(move || {
        let w = levels(frames, native, bottom);
        let mut out = None;
        let bytes = stack_of(|| out = Some(w.run(&w.sim(), &setup())));
        assert_eq!(w.left.get(), (OTHERS, 0));
        let each = if bottom.is_empty() {
            0
        } else {
            frames as u32 - 1
        };
        assert_eq!(w.waits(), waits(each, 0));
        (out.expect("an end"), bytes / frames as usize)
    })
}

#[test]
fn the_last_frame_works() {
    for (native, most) in [("call", LEVEL), ("wide", STACK_SIZE / MAX_DEPTH as usize)] {
        for bottom in ["", ASLEEP] {
            let (out, level) = play(MOST, native, bottom);
            assert_eq!(out.end, (MOST - 2).to_string());
            println!("{native}: {level} bytes for a level");
            // Miri does not lay out the stack as a thread does.
            assert!(
                cfg!(miri) || level < most,
                "{native}: {level} bytes for a level"
            );
        }
    }
}

/// One more is a fault at the call that asks for it, which a call in the
/// program can catch, and each level gives up what it has.
#[test]
fn the_next_one_is_a_fault_in_its_caller() {
    for bottom in ["", ASLEEP] {
        let out = on_a_worker(move || {
            let w = levels(MOST + 1, "call", bottom);
            let out = w.run(&w.sim(), &setup());
            assert_eq!((w.waits(), w.left.get()), (waits(0, 0), (OTHERS, 0)));
            out
        });
        assert_eq!(out.end, "fault stack_overflow");
        // Each chain tells its own part, the innermost first.
        // That one has no frame, and no place.
        assert_eq!(out.traces.len() as u64, MOST);
        assert_eq!(out.traces[0], "fault stack_overflow at ");
        assert_eq!(out.traces[1], "fault stack_overflow at down:3:2");
        let last = out.traces.last().unwrap();
        assert_eq!(last, "fault stack_overflow at down:3:2, it:2:1");
    }
}

/// The frames of a branch count on from the one that has started it, and each
/// branch does so by itself.
#[test]
fn a_branch_is_as_deep_as_its_parent() {
    let mut k = kit("branch");
    k.code(
        "fn $says lambda @4:0 suspending ($gives_int.env borrow) -> ($int)
           r0: ref $gives_int.env
           r1: $int
         b0:
           r1 = call_native $depth, <-> $int>, () @4:1
           return (r1)",
    );
    k.value_of("says", "$gives_int.env");
    k.code(
        "fn $deeper lambda @3:0 suspending ($gives_int.env borrow) -> ($int)
           r0: ref $gives_int.env
           r1: ref $gives_int
           r2: $int
         b0:
           r1 = const $says_value
           r2 = call_value r1, () @3:1
           return (r2)",
    );
    k.value_of("deeper", "$gives_int.env");
    begin(
        &mut k,
        "$int",
        "r1: ref $gives_int
         r2: ref $gives_int
         r3: $int
         r4: $int",
        "b0:
           r1 = const $says_value
           r2 = const $deeper_value
           parallel [r3 = r1, r4 = r2] @2:1
           r3 = int_sub r4, r3 @2:2
           r4 = int_add r4, r3 @2:3
           return (r4)",
    );
    let w = World::new(k);
    for (frames, end) in [
        // `it`, `deeper` and `says`; the other branch has one less.
        (0, "4".to_string()),
        (MAX_DEPTH - 3, (MAX_DEPTH + 1).to_string()),
        (MAX_DEPTH - 2, "fault stack_overflow".into()),
        (MAX_DEPTH - 1, "fault stack_overflow".into()),
    ] {
        let setup = Setup {
            frames,
            ..Setup::default()
        };
        assert_eq!(w.run(&w.sim(), &setup).end, end, "{frames}");
        assert_eq!(w.left.get(), (frames, 0));
    }
}

/// All levels wait for the one at the bottom, and the turn is dropped.
#[test]
fn all_levels_are_dropped() {
    on_a_worker(|| {
        let w = levels(MOST, "wide", ASLEEP);
        let sim = w.sim();
        let end = sim.block_on(given_up(w.turn(&sim, &setup()), 0));
        assert!(end.is_none());
        assert_eq!((sim.runtime().live_tasks(), sim.time().timers()), (0, 0));
    });
}
