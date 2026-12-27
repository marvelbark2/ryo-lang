//! Effects, contexts read, tables used, and what can wait (§10, §11.4(2)).
//!
//! [`infer`] fills every slot but that of errors, by folding over the acts of
//! [`crate::calls`]. The rest of this module is how others ask.
//!
//! What a page does that a route has by `error_page` or `invalid` is no effect of
//! the route: no slot of the route has it, no question below about the route sees
//! it, and [`Paths`] knows no way to it. Whoever asks what a page may do
//! (§13.6(3)) asks the slots of its function. What a page reads is in the slots of
//! the route ([`Place::Page`](crate::calls::Place::Page)).
//!
//! | Asks | What |
//! |---|---|
//! | the rule of safe routes, and of deferred parts of a page | [`unsafe_effects`], [`is_safe`] |
//! | the rule of what a transaction contains | [`unreplayable_effects`], [`is_replayable`] |
//! | lowering, for the form of a call | [`can_wait`] |
//! | lowering, for the form of a function | `Slots::can_wait` |
//! | lowering, for a savepoint | [`Within`], or [`within`] for a single node |
//! | the pass over calls whose value is thrown away | [`IdleCalls`], or [`check_idle_calls`] for a single body |
//! | a report that shows where an effect comes from | [`Paths`] |
//!
//! [`check`] has the rules that nobody else asks about.

mod again;
mod check;
mod found;
mod idle;
mod infer;
mod known;
mod marks;
pub mod path;
mod sums;
#[cfg(test)]
mod tests;
mod units;

pub use idle::IdleCalls;
pub use path::{Part, Paths, Step};

use crate::calls::{Calls, Gaps, Order};
use crate::hir::{BodyId, DefKind, LambdaId, Node, Program, Slots};
use crate::ty::DefId;
use ryo_base::Diagnostic;
use ryo_sig::{Effect, Effects};

/// What [`infer`] found. `errors` is `None` in all of these slots.
#[derive(Debug, Default)]
pub struct Inferred {
    /// Of the bodies.
    pub bodies: Vec<(BodyId, Slots)>,
    /// Of the lambdas.
    pub lambdas: Vec<(BodyId, LambdaId, Slots)>,
    /// Of the `client` functions.
    pub clients: Vec<(DefId, Effects)>,
}

impl Inferred {
    /// Fills the slots and `ClientFnDecl::effects`. What stands in
    /// `Slots::errors` stays.
    pub fn fill(self, program: &mut Program) {
        let put = |slots: &mut Slots, found: Slots| {
            let errors = slots.errors.take();
            *slots = Slots { errors, ..found };
        };
        for (id, found) in self.bodies {
            put(&mut program.body_mut(id).slots, found);
        }
        for (id, lambda, found) in self.lambdas {
            put(program.body_mut(id).lambda_slots_mut(lambda), found);
        }
        for (id, effects) in self.clients {
            if let DefKind::ClientFn(client) = &mut program.def_mut(id).kind {
                client.effects = Some(effects);
            }
        }
    }
}

/// Finds the effects and what else the slots hold. No slot is read, that of
/// errors included.
#[must_use]
pub fn infer(calls: &Calls<'_>, order: &Order) -> Inferred {
    infer::run(calls, order).0
}

/// The rules on effects that no other module has. The slots are filled.
///
/// - What is evaluated at the start: each `let` at the top of a file (§10.4,
///   §11.2(1)), and each option of a declaration, whatever it declares (§12.8).
/// - An invariant has no effects (§5.4(6)).
/// - Nor has the function that is given to `Atom.update` (§10.4, §11.7(2)).
/// - No context reads itself (§12.7(2)). One that does is found in its own
///   slots, among `contexts` or `policy_contexts`. [`Order`] does not tell: a
///   function that calls itself is a group as well.
///
/// However many instances a generic function has, a place in it has at most one
/// report of each code, which names what any of them does.
///
/// [`Gaps`] is of no use here. What was refused adds nothing to the slots. Nor
/// does a function value that was refused, or that names a function without a
/// body, where it is given to a parameter, as it is or under the name of a local
/// `let`. But a call through such a name counts as any function of its type. So
/// does what a `let` at the top of a file holds, what comes out of a `var` or a
/// list, and what a function yields, as in a program without a mistake (§10.3(4)).
#[must_use]
pub fn check(calls: &Calls<'_>) -> Vec<Diagnostic> {
    check::run(calls)
}

/// Whether a safe route can have the effect (§10.2).
#[must_use]
pub const fn is_safe_effect(effect: Effect) -> bool {
    match effect {
        Effect::DbRead
        | Effect::NetRead
        | Effect::StateRead
        | Effect::Time
        | Effect::FsRead
        | Effect::Env => true,
        Effect::DbWrite
        | Effect::Emit
        | Effect::Publish
        | Effect::NetIdem
        | Effect::NetWrite
        | Effect::StateWrite
        | Effect::FsWrite
        | Effect::Sh => false,
    }
}

/// Whether the effect may occur in a transaction (§10.2).
#[must_use]
pub const fn is_replayable_effect(effect: Effect) -> bool {
    match effect {
        Effect::DbRead
        | Effect::DbWrite
        | Effect::Emit
        | Effect::Publish
        | Effect::NetRead
        | Effect::NetIdem
        | Effect::StateRead
        | Effect::Time
        | Effect::FsRead
        | Effect::Env => true,
        Effect::NetWrite | Effect::StateWrite | Effect::FsWrite | Effect::Sh => false,
    }
}

/// The effects that keep a body, a component or a lambda from being safe. What
/// it gives to `after_commit` counts, and what it gives to `after_response`
/// does not (§12.9(3)). `None` if a slot is not computed.
#[must_use]
pub fn unsafe_effects(slots: &Slots) -> Option<Effects> {
    let all = slots.effects?.union(slots.after_commit?);
    Some(
        all.iter()
            .filter(|&effect| !is_safe_effect(effect))
            .collect(),
    )
}

/// Whether [`unsafe_effects`] has none.
#[must_use]
pub fn is_safe(slots: &Slots) -> Option<bool> {
    unsafe_effects(slots).map(Effects::is_empty)
}

/// The effects that keep it out of a transaction. What it gives to either of
/// the two does not count (§19.4(3)). `None` if the slot is not computed.
#[must_use]
pub fn unreplayable_effects(slots: &Slots) -> Option<Effects> {
    let all = slots.effects?.iter();
    Some(
        all.filter(|&effect| !is_replayable_effect(effect))
            .collect(),
    )
}

/// Whether [`unreplayable_effects`] has none.
#[must_use]
pub fn is_replayable(slots: &Slots) -> Option<bool> {
    unreplayable_effects(slots).map(Effects::is_empty)
}

/// Whether a node can wait by itself, apart from the nodes in it: a call, the
/// reading of a context, a statement, a step of a loop, the conversion of a
/// result. It reads `Slots::can_wait` of what the node runs. One that is not
/// computed can: to enter something in the suspending form is never wrong.
#[must_use]
pub fn can_wait(calls: &Calls<'_>, body: BodyId, node: Node) -> bool {
    calls.waits(body, node, &|unit| calls.unit_can_wait(unit))
}

/// The effects of evaluating a node with all that is in it. What it leaves for
/// `after_commit` and `after_response` is not among them. The slots are filled,
/// and one that is not computed has every effect.
///
/// It is what counts for the node (§10.3), and not always what can happen:
///
/// - It may have more. A policy of a table that the node itself reads or changes
///   counts even where a `sudo` has switched it off (interim). What the node
///   calls counts by its slots.
/// - It may have less. What the parameter of a declaration does counts for
///   whoever gives it. So it is missing where the parameter is called or given
///   on, and also where a lambda runs in which that is done. Another function may
///   have made that lambda, so nothing in the node has to show it. And what a
///   stream does counts where the stream is made. So it is missing where one is
///   only read: that `batches` sends a statement for each list (§18.7), and what a
///   producer does (§16.1).
/// - It lacks what was refused, and has nothing of an entry that is in no
///   manifest (interim).
///
/// Whoever must not miss an effect cannot rely on this alone.
///
/// This adds up anew what the function values of a type do, and what reading a
/// value does. Whoever asks for many nodes makes a [`Within`] and asks that.
#[must_use]
pub fn within(calls: &Calls<'_>, body: BodyId, node: Node) -> Effects {
    Within::new(calls).effects(body, node)
}

/// Answers [`within`] for any number of nodes of a program.
///
/// What it has to add up on the way it keeps. So the time is that of the nodes
/// that are asked for with those in them, and of each type and each decoder once.
#[derive(Debug, Clone)]
pub struct Within<'c, 'p>(found::Found<'c, 'p>);

impl<'c, 'p> Within<'c, 'p> {
    /// Nothing is looked at yet. The slots are filled.
    #[must_use]
    pub fn new(calls: &'c Calls<'p>) -> Within<'c, 'p> {
        Within(found::Found::new(calls, Effect::ALL.into_iter().collect()))
    }

    /// The effects that [`within`] tells.
    pub fn effects(&mut self, body: BodyId, node: Node) -> Effects {
        self.0.within(body, node)
    }
}

/// The statements that are a call whose value is lost, where the call has no
/// error and no effect either (§7.2(4)). It reads `Slots::errors` and
/// the slots of [`infer`]. A call of something with a `None`, or that is among
/// the gaps, is passed over. So is one that lacks a body. While anything in the
/// program is a gap, so is one that may run any function of a type, by itself or
/// by what it calls: a function that was refused is not among those of its type.
///
/// One instance of a generic function in which the call does nothing is enough
/// for a report. The instances are bodies of their own, so whoever goes through
/// the bodies drops what an earlier one has reported at the same place. They
/// also make one [`IdleCalls`] and ask that, since this keeps nothing: each time it
/// may look at every body for a gap, at the whole program if there is one, and
/// at all function values of a type.
#[must_use]
pub fn check_idle_calls(calls: &Calls<'_>, gaps: &Gaps, body: BodyId) -> Vec<Diagnostic> {
    IdleCalls::new(calls, gaps).check(body)
}
