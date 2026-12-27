//! The work list: how a tree is lowered without a frame of the native stack for
//! each of its levels.
//!
//! What a node becomes is written as an `async fn` that awaits the values of its
//! operands. Nothing here waits for anything: a future is how Rust writes a
//! function that can stop in the middle, and [`run`] is the list of those that
//! have. It polls the last one. If that one needs the value of another node, it
//! says which ([`Job`]) and stops, and the function for that node is put behind
//! it. When a function is done, its answer goes to the one before it.
//!
//! So a chain of a hundred thousand operators is a hundred thousand small boxes
//! on the heap, and the native stack has one frame of `run` and one of the node
//! at which it is. The order of the code is that of the source, as it would be
//! with calls.
//!
//! A leaf (a name, a literal) is answered at once, without a box.
//!
//! What is borrowed from [`Fx::cx`] is given back before anything is awaited:
//! the function that comes next borrows it, too.
//!
//! ## Alternatives rejected
//!
//! - **A list of steps**, an `enum` with a case for each point at which some
//!   node waits for an operand: some sixty of them, each with fields for what it
//!   has so far. Every rule of the order of evaluation would be spread over
//!   several cases of one `match`.
//! - **Recursion, with a larger stack or one that grows**: there is no depth
//!   that is enough, and growing one needs code that is not safe.
//! - **A pass that turns the tree into a list first**: the operands of `&&` and
//!   of a `match` are not evaluated in the order of a list.

use super::frame::Mark;
use crate::lir::id::BlockId;
use crate::lower::{Cx, Value};
use ryo_sema::hir::{Body, ExprId, StmtId};
use std::cell::{Cell, RefCell, RefMut};
use std::fmt;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

/// Something to lower.
#[derive(Debug, Clone, Copy)]
pub(in crate::lower) enum Job {
    /// An expression, for its value.
    Value(ExprId),
    /// A statement.
    Stmt(StmtId),
    /// A condition, which goes to one of two blocks.
    Condition {
        expr: ExprId,
        yes: BlockId,
        no: BlockId,
    },
    /// The body of a function that defers something, or of a deferred expression
    /// that does, for its value.
    Body(ExprId),
}

/// A function that is not done.
pub(in crate::lower) type Work<'s> = Pin<Box<dyn Future<Output = Value> + 's>>;

/// What the functions of one [`run`] share.
struct Shared<'m, 'c, 'a, 'p> {
    cx: RefCell<&'m mut Cx<'c, 'a, 'p>>,
    /// The body, which can be read while the function is borrowed.
    body: &'p Body,
    /// What the last function has asked for.
    job: Cell<Option<Job>>,
    /// The answer to it.
    answer: Cell<Value>,
}

/// What a function that lowers a node works with: the [`Cx`], and the list on
/// which it puts its operands.
pub(in crate::lower) struct Fx<'s, 'm, 'c, 'a, 'p> {
    shared: &'s Shared<'m, 'c, 'a, 'p>,
}

impl Clone for Fx<'_, '_, '_, '_, '_> {
    fn clone(&self) -> Self {
        *self
    }
}

impl Copy for Fx<'_, '_, '_, '_, '_> {}

impl fmt::Debug for Fx<'_, '_, '_, '_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Fx").finish_non_exhaustive()
    }
}

impl<'s, 'm, 'c, 'a, 'p> Fx<'s, 'm, 'c, 'a, 'p> {
    /// The function that is written. It is given back before anything is
    /// awaited.
    pub(in crate::lower) fn cx(self) -> RefMut<'s, &'m mut Cx<'c, 'a, 'p>> {
        self.shared.cx.borrow_mut()
    }

    /// The body.
    pub(in crate::lower) fn body(self) -> &'p Body {
        self.shared.body
    }

    /// Two new blocks, for the ways that a condition goes.
    pub(in crate::lower) fn blocks(self) -> (BlockId, BlockId) {
        let mut cx = self.cx();
        (cx.func.block(), cx.func.block())
    }

    /// The value of an expression.
    pub(in crate::lower) fn value(self, expr: ExprId) -> Ask<'s, 'm, 'c, 'a, 'p> {
        let leaf = super::leaf(&mut self.cx(), expr);
        self.ask(match leaf {
            Some(value) => Asked::Known(value),
            None => Asked::New(Job::Value(expr)),
        })
    }

    /// An expression whose value nobody wants.
    pub(in crate::lower) async fn unused(self, expr: ExprId) {
        let mark = self.cx().mark();
        self.value(expr).await;
        self.cx().settle(mark);
    }

    /// A statement.
    pub(in crate::lower) fn stmt(self, stmt: StmtId) -> Ask<'s, 'm, 'c, 'a, 'p> {
        self.ask(Asked::New(Job::Stmt(stmt)))
    }

    /// The body of a deferred expression that defers something itself.
    pub(in crate::lower) fn whole(self, root: ExprId) -> Ask<'s, 'm, 'c, 'a, 'p> {
        self.ask(Asked::New(Job::Body(root)))
    }

    /// A condition ([`condition`](crate::lower::flow::condition)).
    pub(in crate::lower) fn condition(
        self,
        expr: ExprId,
        yes: BlockId,
        no: BlockId,
    ) -> Ask<'s, 'm, 'c, 'a, 'p> {
        self.ask(Asked::New(Job::Condition { expr, yes, no }))
    }

    fn ask(self, asked: Asked) -> Ask<'s, 'm, 'c, 'a, 'p> {
        Ask { f: self, asked }
    }
}

enum Asked {
    Known(Value),
    New(Job),
    Waits,
}

/// The value of another node, which is lowered first.
pub(in crate::lower) struct Ask<'s, 'm, 'c, 'a, 'p> {
    f: Fx<'s, 'm, 'c, 'a, 'p>,
    asked: Asked,
}

impl Future for Ask<'_, '_, '_, '_, '_> {
    type Output = Value;

    fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Value> {
        match std::mem::replace(&mut self.asked, Asked::Waits) {
            Asked::Known(value) => Poll::Ready(value),
            Asked::New(job) => {
                self.f.shared.job.set(Some(job));
                Poll::Pending
            }
            Asked::Waits => Poll::Ready(self.f.shared.answer.take()),
        }
    }
}

/// Lowers something, with all that is in it.
pub(in crate::lower) fn run(cx: &mut Cx<'_, '_, '_>, job: Job) -> Value {
    if let Job::Value(expr) = job
        && let Some(value) = super::leaf(cx, expr)
    {
        return value;
    }
    let shared = Shared {
        body: cx.body,
        cx: RefCell::new(cx),
        job: Cell::new(None),
        answer: Cell::new(None),
    };
    let f = Fx { shared: &shared };
    let mut works = vec![Entry::of(f, job)];
    let mut context = Context::from_waker(Waker::noop());
    while let Some(last) = works.last_mut() {
        match last.work.as_mut().poll(&mut context) {
            Poll::Ready(value) => {
                if let Some(mark) = last.mark {
                    // Nothing goes on where there is no value and something is
                    // left: what is in it does not come back, or is missing.
                    let mut cx = f.cx();
                    let is_whole = matches!(last.job, Job::Value(expr) if cx.is_whole(expr));
                    if value.is_none() && !is_whole {
                        cx.forget_down_to(mark);
                        cx.without_value(last.job);
                    }
                    debug_assert!(is_whole || cx.is_balanced(mark, value), "{:?}", last.job);
                }
                works.pop();
                shared.answer.set(value);
            }
            Poll::Pending => match shared.job.take() {
                Some(job) => works.push(Entry::of(f, job)),
                // Only `Ask` makes a function wait.
                None => break,
            },
        }
    }
    shared.answer.take()
}

impl Cx<'_, '_, '_> {
    /// Makes sure that an expression which should have a value and gave none had
    /// a reason: nothing comes here, or the function is refused.
    fn without_value(&mut self, job: Job) {
        let Job::Value(expr) = job else { return };
        // `void`, and what is `void` or `null`, have no register.
        if !self.state.is_refused() && self.ty(self.body.expr(expr).ty).is_some() {
            self.nothing();
        }
    }
}

struct Entry<'s> {
    work: Work<'s>,
    /// What was full before it, if it is an expression.
    mark: Option<Mark>,
    job: Job,
}

impl<'s> Entry<'s> {
    fn of(f: Fx<'s, '_, '_, '_, '_>, job: Job) -> Entry<'s> {
        let mark = matches!(job, Job::Value(_)).then(|| f.cx().mark());
        Entry {
            work: super::start(f, job),
            mark,
            job,
        }
    }
}
