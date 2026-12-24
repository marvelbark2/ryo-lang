//! What the bench and the test of memory share: small loops, a runtime that
//! does no more than it has to, and an allocator that counts.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use ryo_ir::image::{ConstValue, Constant, Image, ImageBuilder};
use ryo_ir::lir::abi::FaultKind;
use ryo_ir::lir::builder::FuncBuilder;
use ryo_ir::lir::frame::FrameSite;
use ryo_ir::lir::func::{FuncKind, HandlerKind, Param, Pos, Signature};
use ryo_ir::lir::id::{ContextId, FuncId, PlanId, SourceId, TypeId};
use ryo_ir::lir::inst::Inst;
use ryo_ir::lir::operand::{CheckMode, TextPart};
use ryo_ir::lir::reg::{RegType, Use};
use ryo_ir::lir::ty::TyRef;
use ryo_ir::lir::wire::List;
use ryo_rt::abi::testing::TestHost;
use ryo_rt::abi::{
    CallTypes, Completion, Failure, NativeCx, NativeFuture, Outcome, Owned, ResultShape,
    SignalKind, Value,
};
use ryo_rt::layout::{ScalarKind, Slot, Word};
use ryo_rt::signal::{self, Budget, Pending, Slow, TaskWords};
use ryo_vm::interp::{
    Answers, Checked, ContextStep, Operands, Program, Reader, Runtime, Trace, call,
};

// ---- the allocator ----

/// `System`, with what each thread takes and gives back noted.
pub struct Counting;

thread_local! {
    static TAKEN: Cell<u64> = const { Cell::new(0) };
    static HELD: Cell<isize> = const { Cell::new(0) };
}

/// How often this thread has allocated.
pub fn taken() -> u64 {
    TAKEN.get()
}

/// The bytes that this thread has taken, less those it has given back.
pub fn held() -> isize {
    HELD.get()
}

// SAFETY: every call goes to `System` unchanged. The notes are plain cells of
// the thread, set up at compile time and without a destructor, so taking them
// allocates nothing and is allowed at any time.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        TAKEN.set(TAKEN.get() + 1);
        HELD.set(HELD.get() + layout.size() as isize);
        // SAFETY: the caller's promise is the one `System` asks for.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        HELD.set(HELD.get() - layout.size() as isize);
        // SAFETY: as above, and `block` came from `System`.
        unsafe { System.dealloc(block, layout) }
    }
}

// ---- the programs ----

/// `fn empty() -> int { 0 }`.
pub const EMPTY: FuncId = FuncId(0);
/// `fn next(n: int) -> int { n + 1 }`.
const NEXT: FuncId = FuncId(1);
/// Counts to its argument, one at a time, in a direct function.
pub const COUNT: FuncId = FuncId(2);
/// The same through a call of `next` each time.
pub const CALLS: FuncId = FuncId(3);
/// The same in a suspending function: it waits when its budget is spent.
pub const WAITS: FuncId = FuncId(4);
/// Calls itself so many times, and waits in the last one.
const DEEP: FuncId = FuncId(5);
/// Calls [`DEEP`], and waits after that.
pub const DEEP_THEN_WAIT: FuncId = FuncId(6);

/// Counts like [`CALLS`], but what it calls fails each time, and it goes on
/// where it has caught that. Both have two texts of their own meanwhile.
pub const CATCHES: FuncId = FuncId(7);
/// Makes two texts and fails.
const FAILS: FuncId = FuncId(8);

/// The image of the programs.
pub fn image() -> Image {
    let mut image = ImageBuilder::new([0; 32]);
    image.add_file("src/cost.ryo");
    let int = TypeId::INT;
    let [zero, one] = [0, 1].map(|n| image.add_constant(Constant::new(int, ConstValue::Int(n))));
    let text = image.add_constant(Constant::new(TypeId::STR, ConstValue::Str("no".into())));
    let result = [TyRef::of(int)];
    let direct = Signature::direct([Param::borrowed(int)], result);
    let suspending = Signature::suspending([Param::borrowed(int)], result);
    let sigs = [
        Signature::direct([], result),
        direct.clone(),
        direct.clone(),
        direct.clone(),
        suspending.clone(),
        suspending.clone(),
        suspending,
        direct.clone(),
        direct,
    ];
    let ids = sigs.clone().map(|sig| image.declare(sig));
    let start = |id: FuncId| {
        let sig = sigs[id.index()].clone();
        let pos = Pos::new(SourceId(0), 1, 1);
        FuncBuilder::new(&image, format!("f{}", id.0), FuncKind::Function, pos, sig)
    };
    let mut made = Vec::new();

    let mut f = start(EMPTY);
    let r = f.plain(int);
    f.push(Inst::Const {
        dst: r,
        value: zero,
    });
    f.push(Inst::Return {
        values: List::of(&[r]),
    });
    made.push(f);

    let mut f = start(NEXT);
    let (n, r) = (f.param(0), f.plain(int));
    f.push(Inst::Const { dst: r, value: one });
    f.push(Inst::IntAdd { dst: r, a: n, b: r });
    f.push(Inst::Return {
        values: List::of(&[r]),
    });
    made.push(f);

    for id in [COUNT, CALLS, WAITS] {
        let mut f = start(id);
        let n = f.param(0);
        let (i, step, more) = (f.plain(int), f.plain(int), f.plain(TypeId::BOOL));
        let (next, body, done) = (f.block(), f.block(), f.block());
        f.push(Inst::Const {
            dst: i,
            value: zero,
        });
        f.push(Inst::Const {
            dst: step,
            value: one,
        });
        f.push(Inst::Jump { to: next });
        f.start(next);
        f.push(Inst::Lt {
            dst: more,
            a: i,
            b: n,
        });
        f.push(Inst::Branch {
            cond: more,
            then: body,
            otherwise: done,
        });
        f.start(body);
        f.push(Inst::SignalCheck {
            mode: CheckMode::Deliver,
        });
        if id == CALLS {
            f.push(Inst::Call {
                results: List::of(&[i]),
                func: NEXT,
                args: List::of(&[Use::read(i)]),
            });
        } else {
            f.push(Inst::IntAdd {
                dst: i,
                a: i,
                b: step,
            });
        }
        f.push(Inst::Jump { to: next });
        f.start(done);
        f.push(Inst::Return {
            values: List::of(&[i]),
        });
        made.push(f);
    }

    let mut f = start(DEEP);
    let n = f.param(0);
    let (r, step, more) = (f.plain(int), f.plain(int), f.plain(TypeId::BOOL));
    let (deeper, last) = (f.block(), f.block());
    f.push(Inst::Const {
        dst: r,
        value: zero,
    });
    f.push(Inst::Lt {
        dst: more,
        a: r,
        b: n,
    });
    f.push(Inst::Branch {
        cond: more,
        then: deeper,
        otherwise: last,
    });
    f.start(deeper);
    f.push(Inst::Const {
        dst: step,
        value: one,
    });
    f.push(Inst::IntSub {
        dst: r,
        a: n,
        b: step,
    });
    f.push(Inst::CallWait {
        results: List::of(&[r]),
        func: DEEP,
        args: List::of(&[Use::read(r)]),
    });
    f.push(Inst::IntAdd {
        dst: r,
        a: r,
        b: step,
    });
    f.push(Inst::Return {
        values: List::of(&[r]),
    });
    f.start(last);
    f.push(Inst::SignalCheck {
        mode: CheckMode::Deliver,
    });
    f.push(Inst::Return {
        values: List::of(&[r]),
    });
    made.push(f);

    let mut f = start(DEEP_THEN_WAIT);
    let (n, r) = (f.param(0), f.plain(int));
    f.push(Inst::CallWait {
        results: List::of(&[r]),
        func: DEEP,
        args: List::of(&[Use::read(n)]),
    });
    f.push(Inst::SignalCheck {
        mode: CheckMode::Deliver,
    });
    f.push(Inst::Return {
        values: List::of(&[r]),
    });
    made.push(f);

    let mut f = start(CATCHES);
    let n = f.param(0);
    let (i, step, more) = (f.plain(int), f.plain(int), f.plain(TypeId::BOOL));
    let got = f.plain(int);
    let texts = [0; 2].map(|_| f.owned(TypeId::STR));
    let failed = f.owned(RegType::Failure);
    let (next, body, caught, done) = (f.block(), f.block(), f.block(), f.block());
    let handler = f.handler(HandlerKind::Catch { faults: true }, caught, failed, None);
    for (dst, value) in [(i, zero), (step, one)] {
        f.push(Inst::Const { dst, value });
    }
    f.push(Inst::Jump { to: next });
    f.start(next);
    f.push(Inst::Lt {
        dst: more,
        a: i,
        b: n,
    });
    f.push(Inst::Branch {
        cond: more,
        then: body,
        otherwise: done,
    });
    f.start(body);
    f.push(Inst::SignalCheck {
        mode: CheckMode::Deliver,
    });
    let parts = [TextPart::Const(text)];
    for dst in texts {
        f.push(Inst::TextBuild {
            dst,
            parts: List::of(&parts),
        });
    }
    f.protect(Some(handler));
    f.push(Inst::Call {
        results: List::of(&[got]),
        func: FAILS,
        args: List::of(&[Use::read(i)]),
    });
    f.protect(None);
    for value in texts {
        f.push(Inst::Release { value });
    }
    f.push(Inst::Copy { dst: i, src: got });
    f.push(Inst::Jump { to: next });
    f.start(caught);
    f.push(Inst::Release { value: failed });
    f.push(Inst::IntAdd {
        dst: i,
        a: i,
        b: step,
    });
    f.push(Inst::Jump { to: next });
    f.start(done);
    f.push(Inst::Return {
        values: List::of(&[i]),
    });
    made.push(f);

    let mut f = start(FAILS);
    let texts = [0; 2].map(|_| f.owned(TypeId::STR));
    for dst in texts {
        f.push(Inst::TextBuild {
            dst,
            parts: List::of(&parts),
        });
    }
    f.push(Inst::Fault {
        kind: FaultKind::Index,
        message: texts[0],
    });
    made.push(f);

    let made: Vec<_> = made
        .into_iter()
        .map(|f| f.finish(&image).unwrap_or_else(|e| panic!("{e}")))
        .collect();
    for (id, f) in ids.into_iter().zip(made) {
        image.define(id, f);
    }
    image.finish().unwrap_or_else(|e| panic!("{e}"))
}

// ---- the runtime ----

/// A runtime of a task that is alone: a yield is over at once.
pub struct Alone {
    words: TaskWords,
    budget: u32,
    asked: Cell<u64>,
}

impl Alone {
    /// One whose task has so many steps at a time.
    pub fn new(budget: u32) -> Rc<Alone> {
        Rc::new(Alone {
            words: TaskWords {
                budget: Cell::new(Budget::full(budget)),
                depth: Cell::new(0),
            },
            budget,
            asked: Cell::new(0),
        })
    }

    /// The frames of the task.
    pub fn depth(&self) -> u64 {
        self.words.depth.get()
    }

    /// How often a check was slow.
    pub fn asked(&self) -> u64 {
        self.asked.get()
    }
}

impl<'r> Runtime<'r> for Alone {
    fn words(&self) -> &TaskWords {
        &self.words
    }

    fn wait(&self, _: FrameSite, _: NativeFuture<'r>) -> NativeFuture<'r> {
        unreachable!("the programs wait only where a check yields")
    }

    fn unwinds(&self, _: SignalKind) {
        unreachable!("there are no signals")
    }

    fn check(&self, _: FrameSite, suspending: bool, mode: signal::CheckMode) -> Checked<'r> {
        self.asked.set(self.asked.get() + 1);
        let (word, slow) = Budget::slow(self.budget, suspending, mode, Pending::None);
        self.words.budget.set(word);
        match slow {
            Slow::GoOn => Checked::GoOn,
            Slow::Yield => {
                Checked::Wait(Box::pin(std::future::ready(Completion::Ready(Value::Void))))
            }
            Slow::Deliver => unreachable!("there are no signals"),
        }
    }

    fn context(&self, _: &mut NativeCx<'_, 'r>, _: ContextId) -> ContextStep<'r> {
        unreachable!("the programs have no contexts")
    }

    fn parallel(
        &self,
        _: &mut NativeCx<'_, 'r>,
        _: Vec<Owned<'r>>,
        _: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        unreachable!("the programs have no `parallel`")
    }

    fn end_parallel(
        &self,
        _: &mut NativeCx<'_, 'r>,
        _: Completion<'r>,
        _: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        unreachable!("the programs have no `parallel`")
    }

    fn plan(
        &self,
        _: &mut NativeCx<'_, 'r>,
        _: PlanId,
        _: Operands<'_, 'r>,
        _: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        unreachable!("the programs have no plans")
    }

    fn end_plan(
        &self,
        _: &mut NativeCx<'_, 'r>,
        _: PlanId,
        _: Completion<'r>,
        _: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        unreachable!("the programs have no plans")
    }

    fn reader(&self, _: &mut NativeCx<'_, 'r>, _: Owned<'r>) -> Box<dyn Reader<'r> + 'r> {
        unreachable!("the programs have no readers")
    }

    fn log(&self, _: &Failure<'r>, _: &Trace) {}

    fn chain_failed(&self, _: &Failure<'r>, _: Trace) {}
}

/// Runs one of the programs, with one argument if it has one. `waits` is
/// called in each wait, and says whether the chain goes on. If not, it is
/// given up, and there is no result.
pub fn run<'r>(
    host: &mut TestHost<'r>,
    program: &'r Program<'_>,
    runtime: &Rc<Alone>,
    func: FuncId,
    arg: Option<i64>,
    mut waits: impl FnMut() -> bool,
) -> Option<i64> {
    let words = arg.map(Word::from_i64);
    let mut out = [Word::ZERO];
    let mut outcome = {
        let mut cx = NativeCx::new(host);
        // SAFETY: the word is an `int`, like the one parameter that these
        // functions have, and the region is one with the descriptors of the
        // program.
        let status = unsafe {
            call(
                &mut cx,
                program,
                runtime.clone(),
                func,
                words.as_slice(),
                &mut out,
            )
        };
        cx.channel().outcome(status)
    };
    loop {
        let mut future = match outcome {
            Outcome::Done => return Some(out[0].as_i64()),
            Outcome::Failed(f) => panic!("a program of the bench fails: {f:?}"),
            Outcome::Waiting(future) => future,
        };
        if !waits() {
            return None;
        }
        let mut cx = Context::from_waker(Waker::noop());
        let Poll::Ready(completion) = Pin::as_mut(&mut future).poll(&mut cx) else {
            unreachable!("the yield of a task that is alone is over at once");
        };
        drop(future);
        let shape = ResultShape::Value(Slot::scalar(ScalarKind::Int));
        outcome = NativeCx::new(host).complete_with(completion, shape, CallTypes::NONE, &mut out);
    }
}
