//! What running code takes from the allocator, counted for the thread of
//! each test: nothing for an iteration, a call and an entry, while a chain
//! waits no more than its frames need, and for the translation of a function
//! no more than a constant times its length.
//!
//! Miri is not asked to count: what it would find here is a use of memory that
//! is wrong or a block that is lost, and the tests of `interp` run the same
//! code for that.

mod interp_cost;

use std::rc::Rc;

use ryo_ir::image::{ConstValue, Constant, Image, ImageBuilder};
use ryo_ir::lir::builder::FuncBuilder;
use ryo_ir::lir::func::{FuncKind, HandlerKind, Param, Pos, Signature};
use ryo_ir::lir::id::{FuncId, SourceId, TypeId};
use ryo_ir::lir::inst::Inst;
use ryo_ir::lir::operand::{CheckMode, TextPart};
use ryo_ir::lir::reg::RegType;
use ryo_ir::lir::ty::{Kind, TyRef};
use ryo_ir::lir::wire::List;
use ryo_rt::abi::testing::TestHost;
use ryo_rt::region::Region;
use ryo_rt::signal::MAX_DEPTH;
use ryo_vm::frame::FIRST_WORDS;
use ryo_vm::interp::Program;
use ryo_vm::interp::testing::with_program;

use interp_cost::{
    Alone, CALLS, COUNT, Counting, DEEP_THEN_WAIT, EMPTY, WAITS, held, image, run, taken,
};

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The iterations of a long run.
const LONG: i64 = 10_000;

fn with(then: impl for<'r> FnOnce(&mut TestHost<'r>, &'r Program<'_>)) {
    with_program(&image(), &[], |program, _| {
        let region = Region::new();
        let mut host = TestHost::over(&region, program.descs());
        then(&mut host, program);
    });
}

/// How often a run to `n` allocates.
fn cost<'r>(
    host: &mut TestHost<'r>,
    program: &'r Program<'_>,
    runtime: &Rc<Alone>,
    func: FuncId,
    n: Option<i64>,
) -> u64 {
    let before = taken();
    let result = run(host, program, runtime, func, n, || true);
    let took = taken() - before;
    assert_eq!(result, Some(n.unwrap_or(0)));
    took
}

#[test]
#[cfg_attr(miri, ignore = "it counts allocations")]
fn an_entry_an_iteration_and_a_call_take_nothing() {
    with(|host, program| {
        let runtime = Alone::new(LONG as u32 + 1);
        for (func, n) in [(EMPTY, None), (COUNT, Some(LONG)), (CALLS, Some(LONG))] {
            // The first run translates the functions and makes a segment.
            assert!(cost(host, program, &runtime, func, n) > 0);
            assert_eq!(cost(host, program, &runtime, func, n), 0, "{func}");
        }
    });
}

/// The slow path of a check in a direct function takes nothing either.
#[test]
#[cfg_attr(miri, ignore = "it counts allocations")]
fn a_spent_budget_takes_nothing() {
    with(|host, program| {
        let runtime = Alone::new(1);
        cost(host, program, &runtime, CALLS, Some(1));
        assert_eq!(cost(host, program, &runtime, CALLS, Some(LONG)), 0);
    });
}

/// A direct function that owes a yield goes on by itself for a whole budget,
/// as if it owed none.
#[test]
fn one_check_of_a_budget_is_slow() {
    with(|host, program| {
        for func in [COUNT, WAITS] {
            let runtime = Alone::new(10);
            let result = run(host, program, &runtime, func, Some(100), || true);
            assert_eq!(result, Some(100));
            assert_eq!(runtime.asked(), 10, "{func}");
        }
    });
}

/// A wait takes the futures of the runtime and of the chain and what the
/// latter yields. Once a chain waits it moves out of the stack, once.
#[test]
#[cfg_attr(miri, ignore = "it counts allocations")]
fn every_wait_takes_the_same() {
    with(|host, program| {
        let runtime = Alone::new(1);
        cost(host, program, &runtime, WAITS, Some(1));
        for n in [1, 2, LONG / 10] {
            assert_eq!(
                cost(host, program, &runtime, WAITS, Some(n)),
                1 + 3 * n as u64
            );
        }
    });
}

/// Runs [`DEEP_THEN_WAIT`] once, for what only a first run takes.
fn warm<'r>(host: &mut TestHost<'r>, program: &'r Program<'_>) {
    cost(host, program, &Alone::new(1), DEEP_THEN_WAIT, Some(1));
}

/// What the chain of [`DEEP_THEN_WAIT`] holds in its two waits, beside its
/// first segment, which the thread keeps.
fn in_waits<'r>(host: &mut TestHost<'r>, program: &'r Program<'_>, deep: i64) -> [isize; 2] {
    let runtime = Alone::new(1);
    let (mut seen, mut n) = ([0; 2], 0);
    let before = held();
    let result = run(host, program, &runtime, DEEP_THEN_WAIT, Some(deep), || {
        seen[n] = held() - before;
        n += 1;
        true
    });
    assert_eq!(result, Some(deep));
    assert_eq!(held(), before, "something is left");
    seen
}

#[test]
#[cfg_attr(miri, ignore = "it counts allocations")]
fn a_chain_that_waits_holds_what_its_frames_need() {
    with(|host, program| {
        warm(host, program);
        let [few, _] = in_waits(host, program, 1);
        assert!(few < 512, "{few} bytes beside the first segment");
        let most = MAX_DEPTH as i64 - 2;
        let [all, after] = in_waits(host, program, most);
        // A frame of `deep` has two words of its own, a result, a parameter
        // and three registers.
        let need = 7 * 8 * most as isize;
        let first = 8 * FIRST_WORDS as isize;
        assert!(all > need - first, "{all} bytes for {need}");
        // The last segment is at most twice what it has to be.
        assert!(all < 2 * need + few + first, "{all} bytes for {need}");
        // When those frames have gone, so has their memory.
        assert!(after < few + 512, "{after} bytes, with few frames {few}");
    });
}

#[test]
#[cfg_attr(miri, ignore = "it counts allocations")]
fn a_chain_that_is_given_up_leaves_nothing() {
    with(|host, program| {
        warm(host, program);
        let runtime = Alone::new(1);
        for deep in [1, MAX_DEPTH as i64 - 2] {
            let before = held();
            let result = run(host, program, &runtime, DEEP_THEN_WAIT, Some(deep), || {
                false
            });
            assert_eq!(result, None);
            assert_eq!(held(), before, "something is left");
            assert_eq!(runtime.depth(), 0);
        }
    });
}

/// A function that makes a text of `len` bytes, lets go of it and waits.
fn text_then_wait(len: usize) -> Image {
    let mut image = ImageBuilder::new([0; 32]);
    image.add_file("src/text.ryo");
    let text = image.add_constant(Constant::new(
        TypeId::STR,
        ConstValue::Str("x".repeat(len).into()),
    ));
    let zero = image.add_constant(Constant::new(TypeId::INT, ConstValue::Int(0)));
    let sig = Signature::suspending([], [TyRef::of(TypeId::INT)]);
    let id = image.declare(sig.clone());
    let pos = Pos::new(SourceId(0), 1, 1);
    let mut f = FuncBuilder::new(&image, "text", FuncKind::Function, pos, sig);
    let (made, r) = (f.owned(TypeId::STR), f.plain(TypeId::INT));
    let parts = [TextPart::Const(text)];
    f.push(Inst::TextBuild {
        dst: made,
        parts: List::of(&parts),
    });
    f.push(Inst::Release { value: made });
    f.push(Inst::SignalCheck {
        mode: CheckMode::Deliver,
    });
    f.push(Inst::Const {
        dst: r,
        value: zero,
    });
    f.push(Inst::Return {
        values: List::of(&[r]),
    });
    let made = f.finish(&image).unwrap_or_else(|e| panic!("{e}"));
    image.define(id, made);
    image.finish().unwrap_or_else(|e| panic!("{e}"))
}

/// What the loop writes texts in goes too while a chain waits.
#[test]
#[cfg_attr(miri, ignore = "it counts allocations")]
fn a_chain_that_waits_keeps_no_text_that_it_made() {
    const LEN: usize = 100_000;
    with_program(&text_then_wait(LEN), &[], |program, _| {
        let region = Region::new();
        let mut host = TestHost::over(&region, program.descs());
        let runtime = Alone::new(1);
        let mut waiting = 0;
        for _ in 0..2 {
            let result = run(&mut host, program, &runtime, FuncId(0), None, || {
                waiting = held();
                true
            });
            assert_eq!(result, Some(0));
        }
        let more = waiting - held();
        assert!(more < 1024, "{more} bytes while it waits");
    });
}

/// What stands around the texts of [`texts`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Around {
    Nothing,
    /// One handler for all of them.
    AHandler,
    /// A handler for each, inside of the one before.
    Handlers,
    /// A check that can wait after each.
    Checks,
}

/// A function that makes `n` texts, one after the other, and then a list of
/// them: `n` sites, and at each of them all texts made so far are full.
fn texts(around: Around, n: usize) -> Image {
    let mut image = ImageBuilder::new([0; 32]);
    image.add_file("src/long.ryo");
    let text = Constant::new(TypeId::STR, ConstValue::Str("a".into()));
    let part = [TextPart::Const(image.add_constant(text))];
    let elem = TyRef::of(TypeId::STR);
    let list = image.add_type("[str]", Kind::List { elem });
    let (param, result) = (Param::borrowed(TypeId::INT), TyRef::of(TypeId::INT));
    let sig = match around {
        Around::Checks => Signature::suspending([param], [result]),
        _ => Signature::direct([param], [result]),
    };
    let id = image.declare(sig.clone());
    let pos = Pos::new(SourceId(0), 1, 1);
    let mut f = FuncBuilder::new(&image, "long", FuncKind::Function, pos, sig);
    let arg = f.param(0);
    let made: Vec<_> = (0..n).map(|_| f.owned(TypeId::STR)).collect();
    let mut handlers = Vec::new();
    for _ in 0..match around {
        Around::Nothing | Around::Checks => 0,
        Around::AHandler => 1,
        Around::Handlers => n,
    } {
        let (failed, entry) = (f.owned(RegType::Failure), f.block());
        let outer = handlers.last().map(|(h, _, _)| *h);
        let h = f.handler(HandlerKind::Cleanup, entry, failed, outer);
        handlers.push((h, entry, failed));
    }
    for (i, dst) in made.iter().enumerate() {
        let inside = handlers.get(i).or(handlers.last());
        f.protect(inside.map(|(h, _, _)| *h));
        f.push(Inst::TextBuild {
            dst: *dst,
            parts: List::of(&part),
        });
        if around == Around::Checks {
            f.push(Inst::SignalCheck {
                mode: CheckMode::Deliver,
            });
        }
    }
    f.protect(None);
    let all = f.owned(list);
    f.push(Inst::NewList {
        dst: all,
        items: List::of(&made),
    });
    f.push(Inst::Release { value: all });
    f.push(Inst::Return {
        values: List::of(&[arg]),
    });
    for (_, entry, failure) in handlers {
        f.start(entry);
        f.push(Inst::Rethrow { failure });
    }
    let f = f.finish(&image).unwrap_or_else(|e| panic!("{e}"));
    image.define(id, f);
    image.finish().unwrap_or_else(|e| panic!("{e}"))
}

/// The bytes that a program keeps for its one function, once it has run.
fn translated(image: &Image) -> isize {
    with_program(image, &[], |program, _| {
        let before = held();
        {
            let region = Region::new();
            let mut host = TestHost::over(&region, program.descs());
            let runtime = Alone::new(1);
            let result = run(&mut host, program, &runtime, FuncId(0), Some(3), || true);
            assert_eq!(result, Some(3));
        }
        held() - before
    })
}

/// The maps of a function whose registers stay full say as much as the square
/// of its length. The image has them packed, and the translation does not
/// unfold them.
#[test]
#[cfg_attr(miri, ignore = "it counts allocations")]
fn a_translation_grows_as_its_function_does() {
    // What the thread keeps for the next chain is not counted.
    translated(&texts(Around::Nothing, 1));
    let n = 250;
    for around in [
        Around::Nothing,
        Around::AHandler,
        Around::Handlers,
        Around::Checks,
    ] {
        let [short, long] = [n, 4 * n].map(|n| translated(&texts(around, n)));
        assert!(short > 0);
        assert!(
            long < 6 * short,
            "{around:?}: {short} bytes for {n} texts, and {long} for four times as many"
        );
    }
}
