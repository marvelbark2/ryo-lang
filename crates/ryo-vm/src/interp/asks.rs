//! The instructions that leave the interpreter: calls of function values and
//! of natives, plans, contexts, readers, savepoints. Each asks once, and what
//! it is answered may be a future. [`Exec::finish`] is where an instruction
//! goes on whose wait has ended.

use ryo_ir::lir::abi::CallTypes as CodeTypes;
use ryo_ir::lir::id::{ContextId, FuncId, PlanId};
use ryo_ir::lir::wire;
use ryo_rt::abi::{
    CallTypes, Completion, Failure, HeldStep, Mark, NativeCx, NativeFuture, Outcome, ResultShape,
    Value,
};
use ryo_rt::layout::{Scalar, ScalarKind, Slot, Word};

use super::exec::{Args, Exec, Go, Stop, internal, sound};
use super::form::{List, Op, Place, R};
use super::regs::{self, op};
use super::runtime::{Answers, ContextStep, Held, Operands, fits};
use super::watch::Watch;
use crate::closure::{self, Answer, Ask};
use crate::native;

/// What an instruction is once a call has ended so.
fn ended(outcome: Outcome<'_>) -> Result<(), Stop<'_>> {
    match outcome {
        Outcome::Done => Ok(()),
        Outcome::Failed(f) => Err(Stop::Fail(sound(f))),
        Outcome::Waiting(future) => Err(Stop::wait(future)),
    }
}

/// The step of a savepoint as an instruction: its result is given to `done`,
/// and if it waits, it is what `held` makes of it in the end.
fn step<'r, T: 'r>(
    step: HeldStep<'r, T>,
    done: impl FnOnce(T),
    held: impl FnOnce(T) -> Value<'r> + 'r,
) -> Result<(), Stop<'r>> {
    match step {
        HeldStep::Done(v) => {
            done(v);
            Ok(())
        }
        HeldStep::Failed(f) => Err(Stop::Fail(sound(f))),
        HeldStep::Waiting(future) => {
            let future: NativeFuture<'r> = Box::pin(async move {
                match future.await {
                    Ok(v) => Completion::Ready(held(v)),
                    Err(f) => Completion::Failed(f),
                }
            });
            Err(Stop::wait(future))
        }
    }
}

/// The words of a call of a native that lie on the stack; more take the buffer.
const FEW_WORDS: usize = 8;

impl<'r, W: Watch> Exec<'r, '_, W> {
    /// Goes on with the instruction at which the innermost function stands,
    /// with what its future yielded.
    pub(super) fn finish(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        completion: Completion<'r>,
    ) -> Result<Go, Stop<'r>> {
        let completion = match completion {
            // A signal above all.
            Completion::Failed(f) => return Err(Stop::Fail(sound(f))),
            c => c,
        };
        match self.body.ops[self.place] {
            Op::CallNative(n) => self.call_native(cx, n, Some(completion))?,
            Op::RunPlan(n) => self.run_plan(cx, n, Some(completion))?,
            Op::Parallel { branches, wanted } => {
                self.parallel(cx, branches, wanted, Some(completion))?;
            }
            Op::ReaderNext {
                more,
                item,
                wanted,
                reader,
            } => self.reader_next(cx, more, item, wanted, reader, Some(completion))?,
            Op::ContextGet { dst, context } => {
                // Whoever computed it is done: ask again.
                nothing(cx, completion)?;
                return self.context_get(cx, dst, context);
            }
            Op::Savepoint { dst } => {
                const MARK: Slot = Slot::scalar(ScalarKind::Int);
                let mut id = [Word::ZERO];
                let shape = ResultShape::Value(MARK);
                ended(cx.complete_with(completion, shape, CallTypes::NONE, &mut id))?;
                op!(self.frame.set(dst, id[0]));
            }
            // The rest has no result: `release_savepoint`, `rollback`, and
            // the yield of `signal_check`. Nothing else waits.
            _ => nothing(cx, completion)?,
        }
        Ok(Go::Next)
    }

    // ---- function values ----

    pub(super) fn new_closure(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        n: u32,
    ) -> Result<(), Stop<'r>> {
        let c = &self.body.closures[n as usize];
        let mut words = self.gather(c.captures);
        self.forget(c.moved);
        let ask = Ask::New {
            func: c.func,
            ty: c.ty,
            captures: &words,
        };
        // SAFETY: *Full*: the captures are of the types of the environment,
        // by the builder or the verifier. Those with a count are moved.
        let answer = unsafe { closure::run(cx, self.program.image(), ask) };
        words.clear();
        self.words = words;
        match answer? {
            Answer::Made(f) => {
                op!(self.frame.set(c.dst, f.into_word()));
                Ok(())
            }
            Answer::Enter(_) => Err(internal("a function value that was asked for is not made"))?,
        }
    }

    pub(super) fn call_value(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        args: List<u32>,
    ) -> Result<Go, Stop<'r>> {
        let callee = args.of(&self.body.offsets)[0];
        let ask = Ask::Enter {
            callee: op!(self.frame.val(callee)),
        };
        // SAFETY: there are no captures.
        let answer = unsafe { closure::run(cx, self.program.image(), ask) };
        let Answer::Enter(func) = answer? else {
            return Err(internal("the function of a function value is not known").into());
        };
        self.enter_body(func, args)?;
        Ok(Go::Entered)
    }

    /// Enters a function that something outside of the code has named.
    fn enter_body(&mut self, func: FuncId, args: List<u32>) -> Result<(), Stop<'r>> {
        if self.program.body(func).param_words as usize != args.len() {
            return Err(internal("a function has other parameters than its call").into());
        }
        // SAFETY: *Full*: the arguments are of the types of the parameters:
        // the static type of the callee says so, by which the builder or the
        // verifier has checked the call. All are borrowed.
        unsafe { self.enter(func, Args::At(args)) }?;
        Ok(())
    }

    // ---- natives and plans ----

    /// The words at these offsets, in the buffer that is used again.
    fn gather(&mut self, offsets: List<u32>) -> Vec<Word> {
        let mut words = core::mem::take(&mut self.words);
        debug_assert!(words.is_empty());
        let at = offsets.of(&self.body.offsets).iter();
        words.extend(at.map(|at| op!(self.frame.get(*at))));
        words
    }

    /// Notes that these registers are empty: what they held is given to
    /// whoever is called.
    fn forget(&self, moved: List<super::form::Release>) {
        for r in moved.of(&self.body.releases) {
            op!(self.frame.empty(r.at));
        }
    }

    pub(super) fn call_native(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        n: u32,
        waited: Option<Completion<'r>>,
    ) -> Result<(), Stop<'r>> {
        let call = &self.body.natives[n as usize];
        let to = call.results.of(&self.body.offsets);
        let types = CodeTypes {
            type_args: wire::List::of(&call.type_args),
            result: call.result,
            value: call.value,
        };
        // The words of the arguments, if they are wanted, and behind them
        // those of the results.
        let from = match waited {
            None => call.args.of(&self.body.offsets),
            Some(_) => &[],
        };
        let all = from.len() + to.len();
        let mut few = [Word::ZERO; FEW_WORDS];
        let mut many = Vec::new();
        let words = match few.get_mut(..all) {
            Some(few) => few,
            None => {
                many = core::mem::take(&mut self.words);
                debug_assert!(many.is_empty());
                many.resize(all, Word::ZERO);
                &mut many[..]
            }
        };
        let (args, out) = words.split_at_mut(from.len());
        for (w, at) in args.iter_mut().zip(from) {
            *w = op!(self.frame.get(*at));
        }
        let step = match waited {
            None => {
                self.forget(call.moved);
                native::Step::Start { args }
            }
            Some(completion) => native::Step::Finish(completion),
        };
        let (image, natives) = (self.program.image(), self.program.natives());
        // SAFETY: *Full* and *Once*: the arguments and the places of the
        // results are those of the native's signature with these types, by
        // the builder or the verifier. What is borrowed is kept by the frame
        // until the call has ended. If it goes on, it is the call that waited
        // at this instruction.
        let outcome = unsafe { native::run(cx, image, natives, call.native, types, step, out) };
        let outcome = ended(outcome);
        if outcome.is_ok() {
            for (to, w) in to.iter().zip(out) {
                op!(self.frame.set(*to, *w));
            }
        }
        if all > FEW_WORDS {
            many.clear();
            self.words = many;
        }
        outcome
    }

    pub(super) fn run_plan(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        n: u32,
        waited: Option<Completion<'r>>,
    ) -> Result<(), Stop<'r>> {
        let plan = self.body.plans[n as usize];
        if !plan.runs {
            return Err(internal("a plan of a kind that is not run").into());
        }
        let want = plan.wanted.of(&self.body.wanted);
        let mut out = self.answers(cx, want);
        let outcome = match waited {
            None => {
                let mut words = self.gather(plan.args);
                // SAFETY: *Full*: the words are those of the operands, whose
                // registers keep what they refer to until the plan has ended.
                let operands =
                    unsafe { Operands::new(&words, plan.operands.of(&self.body.wanted)) };
                let runtime = self.chain.runtime();
                let outcome = runtime.plan(cx, PlanId(plan.plan.0), operands, &mut out);
                words.clear();
                self.words = words;
                outcome
            }
            Some(c) => self.chain.runtime().end_plan(cx, plan.plan, c, &mut out),
        };
        self.answered(outcome, out, want)
    }

    pub(super) fn parallel(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        branches: List<u32>,
        wanted: List<Place>,
        waited: Option<Completion<'r>>,
    ) -> Result<(), Stop<'r>> {
        let want = wanted.of(&self.body.wanted);
        let mut out = self.answers(cx, want);
        let runtime = self.chain.runtime();
        let outcome = match waited {
            None => {
                let branches = branches.of(&self.body.offsets).iter();
                // SAFETY: *Inside* and *Full*. What a register refers to is
                // of the region of the running task, or outlives it.
                let counted = branches.map(|at| unsafe { regs::count_of(self.frame.val(*at)) });
                runtime.parallel(cx, counted.collect(), &mut out)
            }
            Some(c) => runtime.end_parallel(cx, c, &mut out),
        };
        self.answered(outcome, out, want)
    }

    /// Places for these results, in the buffer that is used again.
    fn answers<'a>(&mut self, cx: &NativeCx<'_, 'r>, want: &'a [Place]) -> Answers<'a, 'r> {
        Answers::new(cx.descs(), want, core::mem::take(&mut self.answers))
    }

    /// Writes the results of what has ended so.
    fn answered(
        &mut self,
        outcome: Outcome<'r>,
        out: Answers<'_, 'r>,
        want: &[Place],
    ) -> Result<(), Stop<'r>> {
        let complete = out.is_complete();
        let mut got = out.into_values();
        let mut done = ended(outcome);
        if done.is_ok() {
            if complete {
                for (place, v) in want.iter().zip(got.drain(..)) {
                    op!(self.frame.put(place, v));
                }
            } else {
                done = Err(internal("the runtime has not given every result").into());
            }
        }
        got.clear();
        self.answers = got;
        done
    }

    // ---- contexts ----

    pub(super) fn context_get(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        dst: R,
        context: u32,
    ) -> Result<Go, Stop<'r>> {
        let asked = self.chain.runtime().context(cx, ContextId(context));
        match asked {
            ContextStep::Here(Held::Value(v)) => {
                let place = self.body.place(dst);
                let (slot, ty) = place.value().expect("a register of the language");
                if fits(cx.descs(), slot, ty, &v).is_err() {
                    return Err(internal("the value of a context is not of its type").into());
                }
                op!(self.frame.put(place, v));
                Ok(Go::Next)
            }
            ContextStep::Here(Held::Error(e)) => Err(Stop::Fail(sound(Failure::Error(e)))),
            ContextStep::Here(Held::Fault(f)) => Err(f)?,
            ContextStep::Compute(report) => {
                let entry = &self.program.image().contexts()[context as usize];
                let Some(body) = entry.body else {
                    return Err(internal("a context without a body is not set").into());
                };
                self.enter_body(body, List::EMPTY)?;
                self.reports.push((self.chain.frames(), report));
                Ok(Go::Entered)
            }
            ContextStep::Wait(future) => Err(Stop::wait(future)),
        }
    }

    // ---- readers ----

    pub(super) fn reader_open(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        dst: u32,
        source: u32,
    ) -> Result<(), Stop<'r>> {
        // SAFETY: *Inside* and *Full*. What a register refers to is of the
        // region of the running task, or outlives it.
        let source = unsafe { regs::count_of(self.frame.val(source)) };
        let reader = self.chain.runtime().reader(cx, source);
        op!(self.frame.set(dst, regs::reader_word(reader)));
        Ok(())
    }

    pub(super) fn reader_next(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        more: u32,
        item: R,
        wanted: List<Place>,
        reader: u32,
        waited: Option<Completion<'r>>,
    ) -> Result<(), Stop<'r>> {
        let mut out = self.answers(cx, wanted.of(&self.body.wanted));
        // SAFETY: *Inside* and *Full*. Nobody else uses the reader: it is the
        // register's own, and nothing that it calls reaches this frame.
        let reader = unsafe { self.frame.reader::<'_, 'r>(reader) };
        let outcome = match waited {
            None => reader.next(cx, &mut out),
            Some(c) => reader.end_next(cx, c, &mut out),
        };
        let mut got = out.into_values();
        let done = ended(outcome);
        if done.is_ok() {
            // An item can itself be null.
            let v = got.pop();
            op!({
                self.frame.set(more, Word::from_bool(v.is_some()));
                self.frame
                    .put(self.body.place(item), v.unwrap_or(Value::Null));
            });
        }
        got.clear();
        self.answers = got;
        done
    }

    // ---- savepoints ----

    pub(super) fn savepoint(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        dst: u32,
    ) -> Result<(), Stop<'r>> {
        step(
            cx.take_mark(),
            |mark| op!(self.frame.set(dst, Word::from_bits(mark.id()))),
            |mark| Value::Scalar(Scalar::Int(mark.id() as i64)),
        )
    }

    fn mark(&self, at: u32) -> Mark {
        Mark::new(op!(self.frame.get(at)).bits())
    }

    pub(super) fn release_savepoint(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        mark: u32,
    ) -> Result<(), Stop<'r>> {
        step(cx.release_mark(self.mark(mark)), |()| {}, |()| Value::Void)
    }

    /// Undoes what was held back since the mark. What was caught stays in its
    /// register; if this fails, it is logged where the failure is dealt with.
    pub(super) fn rollback(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        mark: u32,
    ) -> Result<(), Stop<'r>> {
        step(cx.roll_back(self.mark(mark)), |()| {}, |()| Value::Void)
    }
}

/// Ends what yields nothing.
fn nothing<'r>(cx: &mut NativeCx<'_, 'r>, completion: Completion<'r>) -> Result<(), Stop<'r>> {
    ended(cx.complete_with(completion, ResultShape::Void, CallTypes::NONE, &mut []))
}
