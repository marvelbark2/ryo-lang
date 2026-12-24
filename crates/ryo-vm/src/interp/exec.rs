//! The loop: [`Exec`] runs the frames of one chain.
//!
//! [`Exec::run`] goes on until the chain has ended or waits. An arm of its
//! `match` either goes on by itself, or ends with a `Result` that
//! [`Exec::settle`] looks at: a failure walks up the frames there, and a
//! future is handed to whoever entered the chain. What takes more than a few
//! lines is a function of its own in [`super::arms`] and [`super::asks`], so that the state of
//! the loop stays small.

use core::pin::Pin;
use core::ptr::NonNull;
use core::task::{Context, Poll};
use std::rc::Rc;

use ryo_ir::lir::abi::FailureClass;
use ryo_ir::lir::frame::{CALLER_WORD, FrameSite, SITE_WORD};
use ryo_ir::lir::func::{FuncKind, Function};
use ryo_ir::lir::id::{FuncId, HandlerId, Reg, SiteId};
use ryo_rt::abi::{
    Completion, Failure, Fault, FaultKind, NativeCx, NativeFuture, Results, Status, Value,
};
use ryo_rt::layout::{ObjHeader, Word};
use ryo_rt::num::{decimal, float, int};
use ryo_rt::text::TextBuilder;

use super::failure::{At, Failed};
use super::form::{Body, List, NO_SITE, Op, RESULTS, Release, Site};
use super::program::Program;
use super::regs::{self, Frame, op};
use super::runtime::{Checked, Held, Report, Runtime};
use super::watch::{Spot, Watch};
use crate::frame::Chain;

/// How an instruction ends that does not fail and does not wait.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Go {
    /// The next one follows.
    Next,
    /// A function has been entered. The next one follows when it returns.
    Entered,
}

/// Why an instruction is not done.
#[derive(Debug)]
pub(super) enum Stop<'r> {
    /// It fails.
    Fail(Failure<'r>),
    /// A failure that was caught goes on.
    Again(Box<Failed<'r>>),
    /// It waits.
    Wait(Later<'r>),
}

/// What an instruction waits for.
pub(super) struct Later<'r> {
    future: NativeFuture<'r>,
    /// The runtime made it, and it is a wait of the task already: the yield of
    /// a check. Any other becomes one by [`Runtime::wait`].
    made: bool,
}

impl<'r> Stop<'r> {
    /// It waits for this future, of whatever it has called.
    pub(super) fn wait(future: NativeFuture<'r>) -> Stop<'r> {
        Stop::Wait(Later {
            future,
            made: false,
        })
    }
}

impl core::fmt::Debug for Later<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("a future")
    }
}

impl From<Fault> for Stop<'_> {
    #[cold]
    fn from(f: Fault) -> Self {
        Stop::Fail(Failure::Fault(f))
    }
}

/// How the loop ends.
pub(super) enum End<'r> {
    /// The first function has returned. Its frame is still there, with its
    /// results.
    Done,
    /// It has failed, and no frame is left.
    Failed(Box<Failed<'r>>),
    /// The innermost function waits for this.
    Waiting(NativeFuture<'r>),
}

/// What the loop does after [`Exec::settle`].
enum Flow<'r> {
    /// Goes on in the innermost frame, at its place.
    On,
    /// Enters the function of the innermost frame.
    Enter,
    End(End<'r>),
}

/// The fault of a state that must not be.
#[cold]
pub(super) fn internal(message: &'static str) -> Fault {
    Fault::new(FaultKind::Internal, message)
}

/// A failure that comes from outside, where a thrown value may turn out to be
/// no error.
pub(super) fn sound(f: Failure<'_>) -> Failure<'_> {
    match f {
        Failure::Error(e) if e.val().desc().error().is_none() => {
            Failure::Fault(internal("what was thrown is not an error"))
        }
        f => f,
    }
}

/// Where the arguments of a call are.
#[derive(Clone, Copy, Debug)]
pub(super) enum Args<'a> {
    /// They are given to the chain, which has no frame yet.
    Given(&'a [Word]),
    /// In the innermost frame, at these offsets.
    At(List<u32>),
}

/// A chain that runs: its frames, and where the innermost function stands.
pub(super) struct Exec<'r, 'f, W: Watch> {
    pub(super) program: &'r Program<'f>,
    pub(super) chain: Chain<'r>,
    /// The innermost frame, its function, and the place of the instruction
    /// that it executes or waits at. While the loop runs it has the place in
    /// a variable, and this one is what it was when it last left the loop.
    pub(super) frame: Frame,
    pub(super) body: &'r Body,
    pub(super) place: usize,
    /// For each context whose body runs: the number of frames with that of
    /// the body, and the right to report how it ends.
    pub(super) reports: Vec<(u64, Report<'r>)>,
    // Buffers that are used again.
    pub(super) text: TextBuilder,
    pub(super) words: Vec<Word>,
    pub(super) answers: Vec<Value<'r>>,
    /// Whether the loop runs. A chain that is dropped while it does goes with
    /// a panic, and its registers are left as they are.
    running: bool,
    pub(super) watch: W,
}

impl<'r, 'f, W: Watch> Exec<'r, 'f, W> {
    /// A chain without a frame. `func` is what it will enter first.
    pub fn new(
        program: &'r Program<'f>,
        runtime: Rc<dyn Runtime<'r> + 'r>,
        func: FuncId,
        watch: W,
    ) -> Exec<'r, 'f, W> {
        Exec {
            program,
            chain: Chain::new(runtime),
            // SAFETY: a frame without words: every access is outside.
            frame: unsafe { Frame::new(NonNull::dangling(), 0) },
            body: program.body(func),
            place: 0,
            reports: Vec::new(),
            text: TextBuilder::new(),
            words: Vec::new(),
            answers: Vec::new(),
            running: true,
            watch,
        }
    }

    // ---- frames ----

    /// Makes the frame of a call of `func`, copies the arguments to it, and
    /// makes it the innermost one. Nothing has changed if there are too many.
    ///
    /// # Safety
    ///
    /// The words of the arguments are those of the parameters of `func`. The
    /// caller of a moved one gives up its count.
    #[inline]
    pub(super) unsafe fn enter(&mut self, func: FuncId, args: Args<'_>) -> Result<(), Fault> {
        let body = self.program.body(func);
        let base = self.chain.push(body.words)?;
        // SAFETY: the chain has just made a frame of so many words, and it
        // stays until `gone` takes it away.
        let new = unsafe { Frame::new(base, body.words) };
        if W::WATCHES && !cfg!(debug_assertions) {
            for i in 0..body.words {
                // SAFETY: *Inside*. A watcher is shown all words, so all are
                // written.
                unsafe { new.set(i, Word::ZERO) };
            }
        }
        let here = FrameSite {
            func,
            site: SiteId(0),
        };
        let to = body.params_at();
        // SAFETY: the words of the header are in every frame, and those of
        // the parameters in that of `func`: the caller vouches for their
        // number. The offsets are of an op of the innermost function, which
        // reads what is there (*Full*).
        unsafe {
            new.set(SITE_WORD, Word::from_bits(here.word()));
            match args {
                Args::Given(words) => {
                    new.set(CALLER_WORD, Word::ZERO);
                    for (i, w) in words.iter().enumerate() {
                        new.set(to + i as u32, *w);
                    }
                }
                Args::At(offsets) => {
                    self.stand();
                    let caller = self.frame.base().as_ptr().cast::<ObjHeader>();
                    new.set(CALLER_WORD, Word::from_ptr(caller));
                    for (i, at) in offsets.of(&self.body.offsets).iter().enumerate() {
                        new.set(to + i as u32, self.frame.get(*at));
                    }
                }
            }
        }
        self.frame = new;
        self.body = body;
        self.place = 0;
        Ok(())
    }

    /// Writes to the innermost frame at which site it stands.
    #[inline]
    fn stand(&self) -> FrameSite {
        let at = FrameSite {
            func: self.body.func,
            site: SiteId(self.body.site_of[self.place]),
        };
        // SAFETY: *Inside*: the word is of the header.
        unsafe { self.frame.set(SITE_WORD, Word::from_bits(at.word())) };
        at
    }

    /// Takes the innermost frame away, whose function has returned, has
    /// failed or is given up, and goes to the instruction at which its caller
    /// stands. `false` if that is not in this chain.
    #[inline]
    fn gone(&mut self) -> bool {
        if W::WATCHES {
            self.watch.frame_gone(self.body.func, self.all());
        }
        let frame = self.frame;
        // SAFETY: *Inside*: the word is of the header, and `enter` wrote it.
        let caller = unsafe { frame.get(CALLER_WORD) }.as_ptr().cast::<Word>();
        // SAFETY: it is the innermost frame, the last that the chain made of
        // those that are there.
        unsafe { self.chain.pop(frame.base()) };
        let Some(caller) = NonNull::new(caller) else {
            return false;
        };
        // SAFETY: the word 0 of a frame is the address of its caller's, which
        // is there as long as the frames above it, and does not move. Its
        // word 1 was written when it called.
        let at = FrameSite::from_word(unsafe { caller.add(SITE_WORD as usize).read() }.bits());
        self.body = self.program.body(at.func);
        // SAFETY: as above: a frame of this function.
        self.frame = unsafe { Frame::new(caller, self.body.words) };
        self.place = self.body.sites[at.site.index()].place as usize;
        true
    }

    /// The right to report how the innermost function ends, if it is the body
    /// of a context that somebody reads.
    #[inline]
    fn report(&mut self) -> Option<Report<'r>> {
        match self.reports.last() {
            Some((frames, _)) if *frames == self.chain.frames() => {
                self.reports.pop().map(|(_, report)| report)
            }
            _ => None,
        }
    }

    /// The innermost function has returned, and its results are in its frame.
    /// They go to where its caller wants them. `false` if that is not in this
    /// chain; the frame is then still there.
    #[inline]
    fn leave(&mut self) -> bool {
        let (callee, from) = (self.frame, self.body);
        // SAFETY: *Inside*: the word is of the header, and `enter` wrote it.
        if unsafe { callee.get(CALLER_WORD) }.as_ptr().is_null() {
            return false;
        }
        if !self.reports.is_empty()
            && let Some(report) = self.report()
        {
            let result = &from.results[0];
            // SAFETY: *Full*: the function has returned, so its results are
            // there. The value taken out is put back.
            unsafe {
                let v = callee.take_value(result);
                report(Held::Value(regs::again(&v)));
                callee.put(result, v);
            }
        }
        let mut results = [Word::ZERO; 2 * regs::VALUE_WORDS];
        let n = from.result_words;
        for i in 0..n {
            // SAFETY: *Inside* and *Full*, as above.
            results[i as usize] = unsafe { callee.get(RESULTS + i) };
        }
        self.gone();
        let to = self.body.sites[self.body.site_of[self.place] as usize].results;
        for (i, to) in to.of(&self.body.offsets).iter().enumerate() {
            // SAFETY: *Inside*: they are the destinations of the call at
            // which this function stands, with the words of the callee's
            // results, and they are empty.
            unsafe { self.frame.set(*to, results[i]) };
        }
        true
    }

    /// Copies the results of the first function out of its frame, which goes.
    /// Whoever gets the words has their counts.
    pub fn take_results(&mut self, out: &mut [Word]) {
        assert_eq!(out.len(), self.body.result_words as usize, "result words");
        for (i, w) in out.iter_mut().enumerate() {
            // SAFETY: *Inside* and *Full*: the function has returned.
            *w = unsafe { self.frame.get(RESULTS + i as u32) };
        }
        self.gone();
    }

    /// Gives back what these registers of the innermost frame hold.
    #[inline]
    fn release(&self, list: List<Release>) {
        for r in list.of(&self.body.releases) {
            // SAFETY: *Inside*, *Full* and *Once*: the list is a part of what
            // is full at the instruction where the function stands, or what
            // that instruction moves; the callers release each once.
            unsafe { self.frame.release(*r) };
        }
    }

    /// A function as the image has it, with its maps.
    fn function(&self, func: FuncId) -> &'f Function {
        let image = self.program.image();
        image.function(func).expect("a function of the image")
    }

    /// Gives back what is full in the innermost frame during the instruction
    /// at which its function stands, the site `site`: all of it, or what the
    /// handler that takes a failure of this class does not keep.
    fn give_up(&self, site: SiteId, taken: Option<FailureClass>) {
        let at = &self.body.sites[site.index()];
        let class = taken.map(|c| c as usize - 1);
        match &at.full {
            Some(full) => {
                self.expect_during(|_, at| {
                    let owned = full.owned.of(&self.body.releases);
                    owned.iter().any(|r| r.at == at)
                });
                self.release(class.map_or(full.owned, |c| full.given_up[c]));
            }
            None => self.give_up_by_map(site, class.and_then(|c| at.catches[c])),
        }
    }

    /// The same for a site whose function had no room to list what is full:
    /// the maps of the image say it.
    #[cold]
    fn give_up_by_map(&self, site: SiteId, taker: Option<HandlerId>) {
        let f = self.function(self.body.func);
        let full = f.owned().to_vec(site.index());
        self.expect_during(|r, _| full.binary_search(&r).is_ok());
        let kept = taker.map_or(Vec::new(), |h| f.kept().to_vec(h.index()));
        for r in full {
            if kept.binary_search(&r).is_err() {
                let r = self.body.places[r.index()].release();
                // SAFETY: *Inside*, *Full* and *Once*, as in `release`: the
                // set is what is full at that instruction.
                unsafe { self.frame.release(r) };
            }
        }
    }

    // ---- failures ----

    /// Follows a failure from the innermost function outwards (the notes of
    /// `ryo_ir::lir::func`). `None` if a handler takes it, which is then
    /// where the innermost function stands; no frame is left otherwise.
    /// `new` says whether it begins here.
    #[cold]
    fn unwind(&mut self, mut failed: Box<Failed<'r>>, new: bool) -> Option<Box<Failed<'r>>> {
        let mut passes = new;
        loop {
            let body = self.body;
            let site = body.site_of[self.place];
            if W::WATCHES {
                let spot = self.spot(self.place);
                self.watch.failed(spot, &failed.failure, &failed.trace);
            }
            if site == NO_SITE {
                // It has no map, so nobody knows what is full: the frame goes
                // as it is.
                if let Failure::Fault(f) = &mut failed.failure {
                    f.kind = FaultKind::Internal;
                }
            } else {
                let map = SiteId(site);
                let site = &body.sites[map.index()];
                if passes && body.kind != FuncKind::Added {
                    failed.pass(At {
                        func: body.func,
                        pos: site.pos,
                    });
                }
                let class = failed.class();
                let taker = site.catches[class as usize - 1];
                self.give_up(map, taker.map(|_| class));
                if let Some(h) = taker {
                    let c = body.handlers[h.index()];
                    // SAFETY: *Inside*: a register of this function, which is
                    // empty whenever its handler is entered.
                    unsafe {
                        self.frame.set(c.failure, regs::failure_word(Some(failed)));
                    }
                    self.place = c.entry as usize;
                    return None;
                }
            }
            passes = true;
            if let Some(report) = self.report() {
                match &failed.failure {
                    Failure::Error(e) => report(Held::Error(e.clone())),
                    Failure::Fault(f) => report(Held::Fault(f.clone())),
                    // Nothing is held.
                    Failure::Signal(_) => drop(report),
                }
            }
            if !self.gone() {
                return Some(failed);
            }
        }
    }

    // ---- waits ----

    /// The innermost function waits at its instruction: what the chain waits
    /// for.
    fn wait(&mut self, later: Later<'r>) -> Result<NativeFuture<'r>, Fault> {
        let site = self.body.site_of[self.place];
        if site == NO_SITE || !self.body.sites[site as usize].waits {
            drop(later);
            return Err(internal(
                "an instruction that does not wait was given a future",
            ));
        }
        let at = self.stand();
        let future = match later.made {
            true => later.future,
            false => self.chain.runtime().wait(at, later.future),
        };
        self.bury();
        // Whoever waits holds only what it needs.
        self.chain.give_back();
        self.text = TextBuilder::new();
        self.words = Vec::new();
        self.answers = Vec::new();
        Ok(future)
    }

    /// The instruction at which the innermost function stands fails with this,
    /// and no handler has been entered yet.
    #[cold]
    fn fails(&self, failure: Failure<'r>) -> Box<Failed<'r>> {
        if let Failure::Signal(signal) = failure {
            // Wherever it comes from: whoever failed so may not know the task.
            self.chain.runtime().unwinds(signal);
        }
        if let Op::Rollback {
            failure: caught, ..
        } = self.body.ops[self.place]
            && let Some(caught) = op!(self.frame.failure::<'_, 'r>(caught))
        {
            // Its own failure goes on, and nobody will see the one that it
            // was given.
            self.chain.runtime().log(&caught.failure, &caught.trace);
        }
        Failed::new(failure)
    }

    // ---- the loop ----

    /// What follows an instruction that has ended so.
    fn settle(&mut self, ended: Result<Go, Stop<'r>>) -> Flow<'r> {
        let (failed, new) = match ended {
            Ok(Go::Next) => {
                if W::WATCHES {
                    let spot = self.spot(self.place);
                    self.watch.after(spot, self.all());
                }
                self.place += 1;
                return Flow::On;
            }
            Ok(Go::Entered) => return Flow::Enter,
            Err(Stop::Wait(later)) => match self.wait(later) {
                Ok(future) => return Flow::End(End::Waiting(future)),
                Err(fault) => (self.fails(Failure::Fault(fault)), true),
            },
            Err(Stop::Fail(failure)) => (self.fails(failure), true),
            Err(Stop::Again(failed)) => (failed, false),
        };
        match self.unwind(failed, new) {
            None => Flow::On,
            Some(failed) => Flow::End(End::Failed(failed)),
        }
    }

    /// Runs the chain: from the start of the function that has just been
    /// entered, or on from the instruction that waited, with what its future
    /// yielded.
    pub fn run(&mut self, cx: &mut NativeCx<'_, 'r>, waited: Option<Completion<'r>>) -> End<'r> {
        debug_assert!(core::ptr::eq(cx.descs(), self.program.descs()));
        self.running = true;
        let mut entering = waited.is_none();
        if let Some(completion) = waited {
            let ended = self.finish(cx, completion);
            match self.settle(ended) {
                Flow::On => {}
                Flow::Enter => entering = true,
                Flow::End(end) => return end,
            }
        }
        'frame: loop {
            let f = self.frame;
            let body = self.body;
            if entering {
                // *Every function is entered here*, whatever called it: its
                // frame is the innermost one and has its arguments. The
                // native tier, once there is one, runs from here what it has
                // code for.
                if W::WATCHES {
                    self.watch.frame_made(body.func, self.all());
                }
                entering = false;
            }
            let ops = &body.ops[..];
            let mut pc = self.place;
            loop {
                if W::WATCHES {
                    let spot = self.spot(pc);
                    self.watch.before(spot, self.all());
                }
                self.expect_before(pc);

                /// The instruction is done, and the next one follows.
                macro_rules! next {
                    () => {{
                        if W::WATCHES {
                            let spot = self.spot(pc);
                            self.watch.after(spot, self.all());
                        }
                        pc += 1;
                        continue;
                    }};
                }
                /// The instruction is done, and the one at a place follows.
                macro_rules! goto {
                    ($to:expr) => {{
                        if W::WATCHES {
                            let spot = self.spot(pc);
                            self.watch.after(spot, self.all());
                        }
                        pc = $to as usize;
                        continue;
                    }};
                }
                /// Writes what cannot fail.
                macro_rules! put {
                    ($dst:expr, $value:expr) => {{
                        let v = $value;
                        op!(f.set($dst, v));
                        next!()
                    }};
                }
                /// Writes a result, or ends with its fault.
                macro_rules! put_or {
                    ($dst:expr, $value:expr, $word:expr) => {
                        match $value {
                            Ok(v) => put!($dst, $word(v)),
                            Err(e) => Err(Stop::from(e.fault())),
                        }
                    };
                }
                /// The same, of a `decimal`.
                macro_rules! put_decimal_or {
                    ($dst:expr, $value:expr) => {
                        match $value {
                            Ok(v) => {
                                op!(f.set_decimal($dst, v));
                                next!()
                            }
                            Err(e) => Err(Stop::from(e.fault())),
                        }
                    };
                }
                /// Goes on after an arm that is a function of its own.
                macro_rules! arm {
                    ($call:expr) => {{
                        self.place = pc;
                        match $call {
                            Ok(()) => next!(),
                            Err(stop) => Err(Stop::from(stop)),
                        }
                    }};
                }

                let ended: Result<Go, Stop<'r>> = match ops[pc] {
                    Op::Word { dst, bits } => put!(dst, Word::from_bits(bits)),
                    Op::Const { dst, value } => arm!(self.constant(dst, value)),
                    Op::LetGet { dst, id } => arm!(self.let_get(dst, id)),
                    Op::Copy1 { dst, src } => put!(dst, op!(f.get(src))),
                    Op::Copy { dst, src, words } => {
                        op!(f.copy(src, dst, words));
                        next!()
                    }
                    Op::Move { dst, src } => {
                        op!({
                            let w = f.get(src);
                            f.empty(src);
                            f.set(dst, w);
                        });
                        next!()
                    }
                    Op::Retain { dst, src } => put!(dst, op!(f.count(src))),
                    Op::Release(r) => {
                        op!(f.release(r));
                        next!()
                    }

                    Op::IntAdd { dst, a, b } => {
                        put_or!(dst, op!(int::add(f.int(a), f.int(b))), Word::from_i64)
                    }
                    Op::IntSub { dst, a, b } => {
                        put_or!(dst, op!(int::sub(f.int(a), f.int(b))), Word::from_i64)
                    }
                    Op::IntMul { dst, a, b } => {
                        put_or!(dst, op!(int::mul(f.int(a), f.int(b))), Word::from_i64)
                    }
                    Op::IntRem { dst, a, b } => {
                        put_or!(dst, op!(int::rem(f.int(a), f.int(b))), Word::from_i64)
                    }
                    Op::IntDiv { dst, a, b } => {
                        put_decimal_or!(dst, op!(int::div_to_decimal(f.int(a), f.int(b))))
                    }
                    Op::IntNeg { dst, a } => {
                        put_or!(dst, op!(int::neg(f.int(a))), Word::from_i64)
                    }
                    Op::DecAdd { dst, a, b } => {
                        put_decimal_or!(dst, op!(decimal::add(f.decimal(a), f.decimal(b))))
                    }
                    Op::DecSub { dst, a, b } => {
                        put_decimal_or!(dst, op!(decimal::sub(f.decimal(a), f.decimal(b))))
                    }
                    Op::DecMul { dst, a, b } => {
                        put_decimal_or!(dst, op!(decimal::mul(f.decimal(a), f.decimal(b))))
                    }
                    Op::DecDiv { dst, a, b } => {
                        put_decimal_or!(dst, op!(decimal::div(f.decimal(a), f.decimal(b))))
                    }
                    Op::DecRem { dst, a, b } => {
                        put_decimal_or!(dst, op!(decimal::rem(f.decimal(a), f.decimal(b))))
                    }
                    Op::DecNeg { dst, a } => {
                        put_decimal_or!(dst, op!(decimal::neg(f.decimal(a))))
                    }
                    Op::FloatAdd { dst, a, b } => {
                        put!(dst, op!(Word::from_f64(float::add(f.float(a), f.float(b)))))
                    }
                    Op::FloatSub { dst, a, b } => {
                        put!(dst, op!(Word::from_f64(float::sub(f.float(a), f.float(b)))))
                    }
                    Op::FloatMul { dst, a, b } => {
                        put!(dst, op!(Word::from_f64(float::mul(f.float(a), f.float(b)))))
                    }
                    Op::FloatDiv { dst, a, b } => {
                        put!(dst, op!(Word::from_f64(float::div(f.float(a), f.float(b)))))
                    }
                    Op::FloatRem { dst, a, b } => {
                        put!(dst, op!(Word::from_f64(float::rem(f.float(a), f.float(b)))))
                    }
                    Op::FloatNeg { dst, a } => {
                        put!(dst, op!(Word::from_f64(float::neg(f.float(a)))))
                    }
                    Op::DurationAdd { dst, a, b } => arm!(self.duration_add(dst, a, b)),
                    Op::DurationSub { dst, a, b } => arm!(self.duration_sub(dst, a, b)),
                    Op::DurationNeg { dst, a } => arm!(self.duration_neg(dst, a)),
                    Op::DurationMul { dst, a, n } => arm!(self.duration_mul(dst, a, n)),
                    Op::DurationDiv { dst, a, n } => arm!(self.duration_div(dst, a, n)),
                    Op::DurationRatio { dst, a, b } => arm!(self.duration_ratio(dst, a, b)),
                    Op::TimeAdd { dst, t, d } => arm!(self.time_add(dst, t, d)),
                    Op::TimeSub { dst, t, d } => arm!(self.time_sub(dst, t, d)),
                    Op::TimeDiff { dst, a, b } => arm!(self.time_diff(dst, a, b)),
                    Op::Not { dst, a } => put!(dst, op!(Word::from_bool(f.int(a) == 0))),
                    Op::Concat {
                        join,
                        dst,
                        left,
                        moved,
                        right,
                    } => arm!(self.concat(cx, join, dst, (left, moved), right)),

                    Op::EqWord { dst, a, b } => {
                        put!(dst, op!(Word::from_bool(f.int(a) == f.int(b))))
                    }
                    Op::Eq { dst, a, b } => arm!(self.eq(dst, a, b)),
                    Op::LtWord { dst, a, b } => {
                        put!(dst, op!(Word::from_bool(f.int(a) < f.int(b))))
                    }
                    Op::Lt { dst, a, b } => arm!(self.lt(dst, a, b)),
                    Op::LeWord { dst, a, b } => {
                        put!(dst, op!(Word::from_bool(f.int(a) <= f.int(b))))
                    }
                    Op::Le { dst, a, b } => arm!(self.le(dst, a, b)),
                    Op::ListContains { dst, list, value } => {
                        arm!(self.list_contains(dst, list, value))
                    }
                    Op::MapHas { dst, map, key } => arm!(self.map_has(dst, map, key)),

                    Op::IntToDec { dst, a } => {
                        op!(f.set_decimal(dst, int::to_decimal(f.int(a))));
                        next!()
                    }
                    Op::IntToFloat { dst, a } => {
                        put!(dst, op!(Word::from_f64(int::to_float(f.int(a)))))
                    }
                    Op::DecToInt { dst, a } => {
                        put_or!(dst, op!(f.decimal(a)).to_int(), Word::from_i64)
                    }
                    Op::DecToFloat { dst, a } => {
                        put!(dst, Word::from_f64(op!(f.decimal(a)).to_f64()))
                    }
                    Op::FloatToInt { dst, a } => {
                        put_or!(dst, float::to_int(op!(f.float(a))), Word::from_i64)
                    }
                    Op::FloatToDec { dst, a } => {
                        put_decimal_or!(dst, float::to_decimal(op!(f.float(a))))
                    }
                    Op::Parse { dst, text, form } => arm!(self.parse(cx, dst, text, form)),
                    Op::ToNullable { dst, src, moved } | Op::FromNullable { dst, src, moved } => {
                        arm!(self.same_value(dst, src, moved))
                    }
                    Op::IsNull { dst, value } => {
                        let null = op!(f.item(body.place(value))).is_null();
                        put!(dst, Word::from_bool(null))
                    }

                    Op::TextBuild { dst, parts } => arm!(self.text_build(cx, dst, parts)),

                    Op::Len { dst, value, of } => arm!(self.len(dst, value, of)),
                    Op::DecPlaces { dst, value } => {
                        put!(dst, Word::from_i64(places_of(op!(f.decimal(value)))))
                    }
                    Op::Matches { dst, text, pattern } => {
                        arm!(self.matches(cx, dst, text, pattern))
                    }
                    Op::Check { cond, message } => {
                        if op!(f.int(cond)) != 0 {
                            next!()
                        }
                        Err(Stop::from(self.refused(message)))
                    }

                    Op::NewObject { dst, ty, fields } => {
                        arm!(self.new_object(cx, dst, ty, fields))
                    }
                    Op::NewList { dst, ty, items } => arm!(self.new_list(cx, dst, ty, items)),
                    Op::NewMap { dst, ty, entries } => arm!(self.new_map(cx, dst, ty, entries)),
                    Op::NewClosure(n) => arm!(self.new_closure(cx, n)),
                    Op::FieldGet {
                        dst,
                        object,
                        ty,
                        field,
                    } => arm!(self.field_get(dst, object, ty, field)),
                    Op::FieldPresent {
                        dst,
                        object,
                        ty,
                        field,
                    } => arm!(self.field_present(dst, object, ty, field)),
                    Op::Store { root, path, value } => {
                        arm!(self.update(cx, root, path, Some(value), None))
                    }
                    Op::SetAbsent { root, path } => {
                        arm!(self.update(cx, root, path, None, None))
                    }
                    Op::ListGet {
                        dst,
                        list,
                        index,
                        proved,
                    } => arm!(self.list_get(dst, list, index, proved)),
                    Op::ListSlice {
                        dst,
                        list,
                        from,
                        to,
                        inclusive,
                    } => arm!(self.list_slice(cx, dst, list, (from, to), inclusive)),
                    Op::MapGet { dst, map, key } => arm!(self.map_get(dst, map, key)),
                    Op::ListAppend { list, value } => arm!(self.list_append(cx, list, value)),
                    Op::CaseIndex { dst, value } => arm!(self.case_index(dst, value)),
                    Op::IsType { dst, value, ty } => {
                        let is = self.is_of(op!(f.val(value)), ty);
                        put!(dst, Word::from_bool(is))
                    }
                    Op::AsType {
                        dst,
                        value,
                        moved,
                        ty,
                    } => arm!(self.as_type(dst, value, moved, ty)),
                    Op::ErrorStatus { dst, error } => arm!(self.error_status(dst, error)),
                    Op::ErrorName { dst, error } => arm!(self.error_name(cx, dst, error)),
                    Op::ErrorMessage { dst, error } => arm!(self.error_message(cx, dst, error)),

                    Op::ListNext {
                        item,
                        list,
                        at,
                        body: to,
                        done,
                    } => {
                        // Before the first element the place is -1.
                        let next = op!(f.int(at)).wrapping_add(1);
                        match op!(f.val(list)).list_get(next as usize) {
                            Some(v) => {
                                op!({
                                    f.set(at, Word::from_i64(next));
                                    f.put_item(body.place(item), v);
                                });
                                goto!(to)
                            }
                            None => goto!(done),
                        }
                    }
                    Op::MapStart { dst } => {
                        op!(f.set_cursor(dst, ryo_rt::cmp::MapCursor::START));
                        next!()
                    }
                    Op::MapNext {
                        key,
                        value,
                        map,
                        cursor,
                        body: to,
                        done,
                    } => {
                        self.place = pc;
                        match self.map_next(key, value, map, cursor) {
                            Ok(true) => goto!(to),
                            Ok(false) => goto!(done),
                            Err(fault) => Err(Stop::from(fault)),
                        }
                    }
                    Op::RangeNext {
                        at,
                        end,
                        inclusive,
                        body: to,
                        done,
                    } => {
                        let (n, end) = op!((f.int(at), f.int(end)));
                        // The range goes on after `n`, so there is a number
                        // after it.
                        if n < end && (inclusive || n + 1 < end) {
                            op!(f.set(at, Word::from_i64(n + 1)));
                            goto!(to)
                        }
                        goto!(done)
                    }
                    Op::ReaderOpen { dst, source } => arm!(self.reader_open(cx, dst, source)),
                    Op::ReaderNext {
                        more,
                        item,
                        wanted,
                        reader,
                    } => arm!(self.reader_next(cx, more, item, wanted, reader, None)),
                    Op::SignalCheck { mode } => {
                        let budget = &self.chain.words().budget;
                        let (left, slow) = budget.get().step(body.suspending);
                        if !slow {
                            budget.set(left);
                            next!()
                        }
                        self.place = pc;
                        let at = self.stand();
                        match self.chain.runtime().check(at, body.suspending, mode) {
                            Checked::GoOn => next!(),
                            Checked::Fail(s) => Err(Stop::Fail(Failure::Signal(s))),
                            Checked::Wait(future) => Err(Stop::Wait(Later { future, made: true })),
                        }
                    }

                    Op::Call { func, args, moved } => {
                        self.place = pc;
                        // SAFETY: the arguments of a call are of the types of
                        // the parameters, and one that is moved is owned
                        // where the parameter takes a count: the builder or
                        // the verifier has checked it.
                        match unsafe { self.enter(FuncId(func), Args::At(args)) } {
                            Ok(()) => {
                                if cfg!(debug_assertions) {
                                    for r in moved.of(&body.releases) {
                                        op!(f.empty(r.at));
                                    }
                                }
                                entering = true;
                                continue 'frame;
                            }
                            Err(e) => {
                                self.release(moved);
                                Err(Stop::from(e))
                            }
                        }
                    }
                    Op::CallNative(n) => arm!(self.call_native(cx, n, None)),
                    Op::CallValue { args } => {
                        self.place = pc;
                        self.call_value(cx, args)
                    }
                    Op::Parallel { branches, wanted } => {
                        arm!(self.parallel(cx, branches, wanted, None))
                    }
                    Op::ContextGet { dst, context } => {
                        self.place = pc;
                        self.context_get(cx, dst, context)
                    }
                    Op::RunPlan(n) => arm!(self.run_plan(cx, n, None)),

                    Op::Throw { error } => Err(Stop::Fail(Failure::Error(op!(f.take(error))))),
                    Op::Fault { kind, message } => Err(Stop::from(self.raise(kind, message))),
                    Op::Rethrow { failure } => Err(match op!(f.take_failure(failure)) {
                        Some(failed) => Stop::Again(failed),
                        None => Stop::from(internal("no failure is there to go on")),
                    }),
                    Op::NoFailure { dst } => put!(dst, regs::failure_word(None)),
                    Op::FailureKind { dst, failure } => {
                        let class = op!(f.failure(failure)).map_or(0, |f| f.class() as i64);
                        put!(dst, Word::from_i64(class))
                    }
                    Op::FailureError {
                        dst,
                        failure,
                        moved,
                    } => arm!(self.failure_error(dst, failure, moved)),
                    Op::FaultName { dst, failure } => arm!(self.fault_name(cx, dst, failure)),
                    Op::FaultMessage { dst, failure } => {
                        arm!(self.fault_message(cx, dst, failure))
                    }
                    Op::JoinFailures {
                        dst,
                        earlier,
                        later,
                    } => {
                        self.join_failures(dst, earlier, later);
                        next!()
                    }

                    Op::Savepoint { dst } => arm!(self.savepoint(cx, dst)),
                    Op::ReleaseSavepoint { mark } => arm!(self.release_savepoint(cx, mark)),
                    Op::Rollback { mark, .. } => arm!(self.rollback(cx, mark)),

                    Op::Jump { to } => goto!(to),
                    Op::Branch {
                        cond,
                        then,
                        otherwise,
                    } => goto!(if op!(f.int(cond)) != 0 {
                        then
                    } else {
                        otherwise
                    }),
                    Op::Switch {
                        value,
                        targets,
                        otherwise,
                    } => {
                        let n = usize::try_from(op!(f.int(value))).ok();
                        let targets = targets.of(&body.offsets);
                        goto!(n.and_then(|n| targets.get(n)).copied().unwrap_or(otherwise))
                    }
                    Op::Return { values } => {
                        for (i, at) in values.of(&body.offsets).iter().enumerate() {
                            // The results stand before all registers.
                            op!(f.set(RESULTS + i as u32, f.get(*at)));
                        }
                        self.expect_returned(values);
                        self.place = pc;
                        if self.leave() {
                            if W::WATCHES {
                                let spot = self.spot(self.place);
                                self.watch.after(spot, self.all());
                            }
                            self.place += 1;
                            continue 'frame;
                        }
                        return End::Done;
                    }

                    Op::BytesGet {
                        dst,
                        bytes,
                        index,
                        proved,
                    } => arm!(self.bytes_get(dst, bytes, index, proved)),
                    Op::BytesSlice {
                        dst,
                        bytes,
                        from,
                        to,
                        inclusive,
                    } => arm!(self.bytes_slice(cx, dst, bytes, (from, to), inclusive)),
                    Op::Exchange {
                        dst,
                        root,
                        path,
                        value,
                    } => arm!(self.update(cx, root, path, Some(value), Some(dst))),
                };
                if !matches!(ended, Ok(Go::Entered)) {
                    self.place = pc;
                }
                match self.settle(ended) {
                    Flow::On => {}
                    Flow::Enter => entering = true,
                    Flow::End(end) => return end,
                }
                continue 'frame;
            }
        }
    }

    // ---- for a watcher ----

    fn spot(&self, place: usize) -> Spot {
        let site = self.body.site_of[place];
        Spot {
            func: self.body.func,
            at: self.body.code_at[place],
            site: (site != NO_SITE).then_some(SiteId(site)),
        }
    }

    /// All words of the innermost frame.
    fn all<'a>(&self) -> &'a [Word] {
        // SAFETY: *Inside*. Every word has been written: `Chain::push` does it
        // in a debug build, and `enter` in any other that watches. Only a
        // watcher sees them, and nothing is written meanwhile.
        unsafe { self.frame.words(0, self.body.words) }
    }

    // ---- what a debug build checks ----

    /// Compares the owned registers that are full with the map of the
    /// instruction that is about to be executed.
    #[inline(always)]
    fn expect_before(&self, place: usize) {
        if cfg!(debug_assertions) {
            let site = self.body.site_of[place];
            if site != NO_SITE {
                let Site { full, moved, .. } = &self.body.sites[site as usize];
                let moved = moved.of(&self.body.offsets);
                match full {
                    Some(full) => {
                        let full = full.owned.of(&self.body.releases);
                        self.expect("before", place, |_, at| {
                            moved.contains(&at) || full.iter().any(|r| r.at == at)
                        });
                    }
                    None => {
                        let f = self.function(self.body.func);
                        let full = f.owned().to_vec(site as usize);
                        self.expect("before", place, |r, at| {
                            moved.contains(&at) || full.binary_search(&r).is_ok()
                        });
                    }
                }
            }
        }
    }

    /// Compares them with what is full during the instruction, after it has
    /// moved its operands.
    #[inline(always)]
    fn expect_during(&self, full: impl Fn(Reg, u32) -> bool) {
        if cfg!(debug_assertions) {
            self.expect("during", self.place, full);
        }
    }

    /// Notes the results as moved. No owned register is full then.
    #[inline(always)]
    fn expect_returned(&self, values: List<u32>) {
        if cfg!(debug_assertions) {
            for at in values.of(&self.body.offsets) {
                if self.body.owned.iter().any(|(_, owned)| owned == at) {
                    op!(self.frame.empty(*at));
                }
            }
            self.expect("after", self.place, |_, _| false);
        }
    }

    /// Whether each owned register, named by its number and its first word,
    /// is full as `full` says.
    #[cold]
    fn expect(&self, when: &str, place: usize, full: impl Fn(Reg, u32) -> bool) {
        for (r, at) in &self.body.owned {
            // SAFETY: *Inside*: a register of the function, in a debug build.
            let is = unsafe { self.frame.is_full(*at) };
            assert_eq!(
                is,
                full(*r, *at),
                "whether the register at word {at} is full {when} the instruction at place \
                 {place} of {}, against its map",
                self.body.func,
            );
        }
    }

    /// Writes junk to the words of all frames that nothing reads after the
    /// wait, if the maps are right.
    fn bury(&self) {
        if !cfg!(debug_assertions) {
            return;
        }
        let mut frame = self.frame.base();
        loop {
            // SAFETY: a frame of the chain, with its header; all of them
            // stand at a site now.
            let (caller, at) = unsafe { (frame.read(), frame.add(1).read()) };
            let at = FrameSite::from_word(at.bits());
            let bury = |i: u32| {
                // SAFETY: *Inside*, of that frame. The word is neither owned
                // nor read again before it is written.
                unsafe {
                    frame
                        .add(i as usize)
                        .write(Word::from_bits(crate::frame::JUNK))
                };
            };
            let body = self.program.body(at.func);
            match body.sites[at.site.index()].dead {
                Some(dead) => dead.of(&body.offsets).iter().copied().for_each(bury),
                None => self.dead(body, at.site).for_each(bury),
            }
            match NonNull::new(caller.as_ptr().cast::<Word>()) {
                Some(next) => frame = next,
                None => return,
            }
        }
    }

    /// The words of registers that are neither owned nor read after a wait at
    /// this site, for a function that had no room to list them.
    fn dead(&self, body: &'r Body, site: SiteId) -> impl Iterator<Item = u32> + use<'r, W> {
        let f = self.function(body.func);
        let full = f.owned().to_vec(site.index());
        let wait = f.site(site).and_then(|site| site.wait);
        let live = wait.map(|wait| f.live().to_vec(wait as usize));
        let places = body.places.iter().enumerate();
        let dead = places.filter(move |(r, _)| {
            let r = Reg(*r as u32);
            let read = |live: &Vec<Reg>| live.binary_search(&r).is_ok();
            full.binary_search(&r).is_err() && !live.as_ref().is_none_or(read)
        });
        dead.flat_map(|(_, p)| p.at..p.at + p.words)
    }
}

/// How many digits after the point a `decimal` needs.
fn places_of(d: ryo_rt::layout::Decimal) -> i64 {
    // The digits after the point, as a number of 18 digits.
    let mut rest = (d.0 % ryo_rt::layout::Decimal::ONE.0) as i64;
    if rest == 0 {
        return 0;
    }
    let mut places = 18;
    while rest % 10 == 0 {
        rest /= 10;
        places -= 1;
    }
    places
}

impl<W: Watch> Drop for Exec<'_, '_, W> {
    /// Gives up what is left of a chain that waits: each frame, from the
    /// innermost outwards, by the map of the site at which it stands. No
    /// handler runs. Then the chain gives back its memory and the depth, and
    /// after a panic in the loop it does this last step alone.
    fn drop(&mut self) {
        if core::mem::replace(&mut self.running, true) {
            return;
        }
        while self.chain.frames() > 0 {
            self.give_up(SiteId(self.body.site_of[self.place]), None);
            drop(self.report());
            self.gone();
        }
    }
}

/// A chain that waits. It is the one future that its caller sees.
///
/// It owns the chain and what the chain waits for, and drops that first. When
/// the wait has ended it yields a [`Completion::Finish`], and there, in a
/// context, the chain goes on: a future has none, and runs no code of the
/// program.
pub(super) struct Waiting<'r, 'f, W: Watch> {
    // The order of the fields is that in which they are dropped.
    future: Option<NativeFuture<'r>>,
    chain: Option<Box<Exec<'r, 'f, W>>>,
}

impl<'r, 'f: 'r, W: Watch + 'r> Waiting<'r, 'f, W> {
    /// The future of a chain that waits for `future`.
    pub fn of(mut chain: Box<Exec<'r, 'f, W>>, future: NativeFuture<'r>) -> NativeFuture<'r> {
        chain.running = false;
        Box::pin(Waiting {
            future: Some(future),
            chain: Some(chain),
        })
    }
}

impl<'r, 'f: 'r, W: Watch + 'r> Future for Waiting<'r, 'f, W> {
    type Output = Completion<'r>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Completion<'r>> {
        let this = self.get_mut();
        let future = this.future.as_mut().expect("a wait that has not ended");
        let Poll::Ready(completion) = future.as_mut().poll(cx) else {
            return Poll::Pending;
        };
        this.future = None;
        let resumed = Resumed {
            completion,
            chain: this.chain.take().expect("the chain that waits"),
        };
        Poll::Ready(Completion::Finish(Box::new(move |cx, results| {
            resumed.go_on(cx, results)
        })))
    }
}

/// A chain whose wait has ended. Dropped, it gives up what the wait yielded
/// and then the chain, as [`Waiting`] does.
struct Resumed<'r, 'f, W: Watch> {
    completion: Completion<'r>,
    chain: Box<Exec<'r, 'f, W>>,
}

impl<'r, 'f: 'r, W: Watch + 'r> Resumed<'r, 'f, W> {
    fn go_on(self, cx: &mut NativeCx<'_, 'r>, results: &mut Results<'_, 'r>) -> Status {
        let Resumed {
            completion,
            mut chain,
        } = self;
        match chain.run(cx, Some(completion)) {
            End::Done => {
                let mut words = [Word::ZERO; regs::VALUE_WORDS];
                let value = match chain.body.results.first().and_then(|p| p.value()) {
                    None => {
                        chain.take_results(&mut []);
                        Value::Void
                    }
                    Some((slot, _)) => {
                        chain.take_results(&mut words[..slot.words() as usize]);
                        // SAFETY: the words of a result of this slot, whose
                        // count `take_results` has given.
                        unsafe { regs::value_of(&words, slot) }
                    }
                };
                match results.put_value(value) {
                    Ok(()) => Status::Done,
                    Err(e) => cx.fault(
                        FaultKind::Internal,
                        format!("the result of a function that waited does not fit: {e}"),
                    ),
                }
            }
            End::Failed(failed) => chain.failed(cx, *failed),
            End::Waiting(future) => cx.wait(Waiting::of(chain, future)),
        }
    }
}

impl<'r, W: Watch> Exec<'r, '_, W> {
    /// The chain has failed to whoever entered it.
    pub fn failed(&self, cx: &mut NativeCx<'_, 'r>, failed: Failed<'r>) -> Status {
        let Failed { failure, trace } = failed;
        self.chain.runtime().chain_failed(&failure, trace);
        cx.fail(failure)
    }
}
