//! From a checked program to LIR.
//!
//! `lower` takes a program without errors whose slots are all filled. It
//! asks the program three things and works nothing out again:
//!
//! - in which form a function is entered: its own `Slots::can_wait` says it;
//! - the form of a call, of the reading of a context, and of whatever else a
//!   node does: [`ryo_sema::effects::can_wait`]. Never the effects, and never
//!   the callee's name;
//! - what a call leaves out, and in which order defaults run: the lists in the
//!   node.
//!
//! It reads no error set. What can fail has an edge to the handler around it,
//! even if the callee throws nothing: an edge that is not taken costs nothing,
//! and no set would tell of a fault or a signal.
//!
//! | Module | Lowers |
//! |---|---|
//! | [`expr`], [`flow`], [`call`] | every node that is not in the next rows |
//! | [`fail`] | `throw`, `catch`, `require`, `defer`: see there for who calls it where |
//! | [`data`] | statements |
//! | [`web`], [`markup`] | what only routes and markup have |
//!
//! # From the program to an image
//!
//! `lower` has two steps. In `call::program::functions` all functions of the
//! program are declared and then lowered. In `call::program::close` the plans
//! and the rest of the image are written. Tasks with plans of their own add
//! these between the two, when each function has its number.
//!
//! Who lowers a node of its own kind has four ways to lower what is in it, and
//! needs no other: `expr::value`; `expr::unused`, for an expression whose value
//! nobody wants; `flow::condition`, with the block for each answer; and
//! `flow::choose::arms`, for the arms of a `match`, which those of a `catch` are
//! too.

pub mod call;
pub mod data;
pub mod expr;
pub mod fail;
pub mod flow;
pub mod markup;
pub mod web;

use crate::image::ImageBuilder;
use crate::lir::builder::FuncBuilder;
use crate::lir::id::{FuncId, HandlerId, Reg};
use ryo_base::{SourceDb, Span};
use ryo_plan::id::{CodecId, StatementId};
use ryo_plan::plans::Plans;
use ryo_sema::calls::{Calls, Unit};
use ryo_sema::hir::{Body, BodyId, ExprId, LambdaId, LocalId};
use ryo_sema::ty::Ty;
use std::collections::HashMap;

/// Where the value of an expression is. `None` if it has none: its type is
/// `void`, or nothing comes back from it.
pub type Value = Option<Reg>;

/// The whole program, while it is lowered.
#[derive(Debug)]
pub struct Lowering<'a, 'p> {
    /// The program, with what its nodes call.
    pub calls: &'a Calls<'p>,
    /// Where the functions go.
    pub image: &'a mut ImageBuilder,
    /// The functions of bodies and lambdas. All are declared before the first
    /// one is lowered, so that they can call each other.
    pub funcs: HashMap<Unit, FuncId>,
    /// The sources, for the positions in functions and in faults.
    pub sources: &'a SourceDb,
    /// The plans so far. They are written into the image once, at the end.
    pub plans: Plans,
    /// The codecs of the types that the runtime reads or writes. Whoever lowers
    /// a node looks one up; a type without one is [`missing`](Lowering::missing).
    pub codecs: HashMap<Ty, CodecId>,
    /// The statements, each by the node that runs it.
    pub statements: HashMap<(BodyId, ExprId), StatementId>,
    /// What no module lowers yet. If there is any, there is no image.
    ///
    /// A test that prints functions may go on without one. It works on a clone of
    /// the builder and puts a `fault internal` wherever a body is missing.
    pub missing: Vec<Missing>,
    /// What [`call`] and [`expr`] keep for the whole program.
    pub made: call::Made<'a, 'p>,
}

/// Something that is not lowered yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Missing {
    /// What, as a word for people.
    pub what: &'static str,
    /// Where it stands.
    pub span: Span,
}

/// One function, while it is lowered.
#[derive(Debug)]
pub struct Cx<'c, 'a, 'p> {
    /// The program around it.
    pub whole: &'c mut Lowering<'a, 'p>,
    /// The body it is of, or is in.
    pub id: BodyId,
    /// The same.
    pub body: &'p Body,
    /// The lambda, if it is one.
    pub lambda: Option<LambdaId>,
    /// The code so far.
    pub func: FuncBuilder,
    /// Where the locals are.
    pub locals: HashMap<LocalId, Reg>,
    /// The handler around the code that comes next. Only [`Cx::guard`] changes
    /// it, together with [`FuncBuilder::protect`].
    pub handler: Option<HandlerId>,
    /// What [`fail`] keeps for the function.
    pub defers: fail::Defers,
    /// What [`expr`] and [`flow`] keep for the function.
    pub state: expr::State,
}

impl Cx<'_, '_, '_> {
    /// Notes that something is not lowered yet, and goes on without a value.
    pub fn missing(&mut self, what: &'static str, span: Span) -> Value {
        self.whole.missing.push(Missing { what, span });
        None
    }
}
