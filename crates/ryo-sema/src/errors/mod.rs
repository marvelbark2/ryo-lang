//! What can be thrown, and where it is caught (§9).
//!
//! [`infer`] finds the error sets: of bodies, of lambdas and of `client`
//! functions. It folds over the acts of [`crate::calls`], going up the
//! tree of a body, since a `catch` takes errors away (§9.8(3)). What a library
//! function or a table operation throws by itself is added here; what a node
//! calls, names, or is given is asked of `calls` and nowhere else.
//!
//! What a stream throws comes out of whoever reads it: the errors of what a
//! [`Place::Producer`] is given, and those of an [`Act::Policy`] that is
//! `is_later`. They count for the unit that makes the stream, and are kept apart
//! from its others, since a `catch` that may be over before somebody reads
//! does not take them away.
//!
//! Who asks whether a set has an error asks [`can_contain`], never
//! [`ErrorSet::contains`], which looks for the name alone (§9.8(6)).
//!
//! | Module | Has |
//! |---|---|
//! | here | what others ask |
//! | `sets` | [`infer`]: reads the program once and makes the graph |
//! | `flow` | the graph of units and `catch`es, and the least fixpoint over it |
//! | `scopes` | which `catch` is around a node, what an arm takes, and the ways of a stream out of an operand |
//! | `leaves` | what a node throws by itself, and what the parameters of a route do |
//! | `known` | the errors by numbers, those of the library, and [`MAX_ERROR_TYPES`] |
//! | `requires` | [`check_bare_requires`] |
//! | `refusals` | [`Refusals`]: who turns callers away, and what the program says about it |
//! | `facts` | the least facts that follow from that, as far as somebody asks |
//! | `alike` | which streams can be one another, where only their types are known |
//!
//! # Four sets
//!
//! A unit is a body or a lambda. What it throws is kept in four sets, and the slot
//! is their union: its own errors; those of policies that a `sudo` around the unit
//! switches off; those of policies that nothing switches off; and the later ones,
//! of streams. The first three come out of a call at once, and a `catch` takes
//! from them alike. From the later ones it takes the same if nobody can still
//! read the stream when the `catch` is over, and nothing if somebody can. `scopes`
//! has the five ways in which a stream leaves an operand. In doubt the errors
//! pass, so a set may have one that no run throws (§9.8(4)). It lacks what has no act
//! in `calls`, what a stream throws to who was only given it, and what the two
//! leniencies below take.
//!
//! # How the sets are found
//!
//! Whether a `catch` or a use lets an error through depends on that error and on
//! which of the four sets it is in, and on nothing else that is thrown. So the
//! errors never meet, and the least fixpoint is a question of reachability, asked
//! for one error after the other. The graph has a spot for each unit and for each
//! `catch`. A leaf throws at the innermost `catch` around it, or at its unit.
//! A use says that what comes out of a unit arrives at a spot, and into which of
//! the sets there; the same unit at the same spot is one use, however often it
//! stands there. From a `catch` an error goes on to the one around it, or to the
//! unit, if it is not taken. A spot remembers in which sets the error has been
//! there, so each use and each `catch` is passed at most once for each error and
//! set: with N nodes, U uses, C `catch`es and E errors this takes O(N + (U + C)·E)
//! steps, and O(N + U) memory beside the sets. Rings need no care, since what
//! arrives again is dropped. That the sets start empty is what makes them the least
//! ones.
//!
//! The tests count the steps of large programs. They allow five for each part of
//! the bound, and N has the definitions and the columns of tables too, which are
//! gone through once. One thing is not within it: each parameter of a route is
//! looked for in the whole path, here as in `calls`.
//!
//! The marks of an error are taken back by a list of what was marked. An error
//! that few functions throw costs little, however large the program is.
//!
//! A `defer` stands at its unit, past every `catch` around it (§9.6(1)). A lambda is
//! a unit of its own, so what it throws comes out where its act stands.
//!
//! # Interim readings
//!
//! These are not settled, and each stands in one place of the code:
//!
//! - A stream throws to whoever reads it, and its errors count for whoever makes
//!   it, calls or names what makes it. Who only reads one that it was given adds
//!   nothing. Where a call of the library or of a `client` function yields a
//!   stream, `Overflow` and `Upstream` are the errors of reading.
//! - A response is as open as what it was made of, and one of several branches as
//!   the most open of them. Taken by its type alone, it would keep the errors of a
//!   stream that has been read, and only once the results of routes are converted.
//! - What an entry throws that runs every job of the program is *any*.
//! - Of an `sql` literal only `one` throws, `NotFound`.
//! - What the server refuses before it binds a parameter is in no set, and
//!   neither are the errors of the guards of a route's groups, and of what
//!   `use` names.
//! - What `expect_throws` and `stub` run is counted by its [`Place`], as for any
//!   function of the library.
//! - What a `sudo` leaves of the contexts in the condition of a `require`, and
//!   what counts of them where policies are off, is said in `requires`.
//! - [`Refusals`] is in doubt about every stream that somebody reads, even in the
//!   body that made it, and about every function that was an element, a field or one
//!   of two branches: either can be any one of its type that is a value somewhere. A
//!   stream that the library or a `client` function makes by itself is none of them. One
//!   of the program can have lost refinements of its items since it was made, so there
//!   the types count that differ in nothing else: `alike` says how that is found, and
//!   where it is a doubt too many. The functions given to a constructor, to a job, or to
//!   an entry that puts them off are nothing to it. It is in doubt, too, about what the
//!   defaults do with the parameters before them if a call leaves out some that use very
//!   many: `refusals` has the limit.
//! - A `throw` in a policy makes nobody a guard. The database runs the condition with
//!   the statement (§21.2(1)), so a refusal there belongs to the library, whatever the
//!   program wrote. The sets have it all the same, by [`Act::Policy`]. The contexts
//!   that a policy reads are not lost by that: whoever sends the statement reads them
//!   (§21.2(2)), and each is a question of its own. The test for it is
//!   `neither_policies_nor_parameters_are_followed`.
//!
//! Two leniencies are known and left as they are:
//!
//! - If a function of the program built the query of a stream of rows, a `catch`
//!   around the call takes what the policies of that function throw, though the
//!   statements are sent later. `calls` has a second act for such a function, but
//!   at [`Place::Kept`], which throws nothing.
//! - `Overflow` and `Upstream` come later where a node runs the entry or the
//!   `client` function that makes the stream. Where one is given by its name to
//!   somebody who runs it and hands the stream on, all its errors are thrown at
//!   once, and a `catch` around that takes these two with the others. In a lambda
//!   that calls it they come later.
//!
//! # Who builds on this
//!
//! Whether something is a guard is asked of [`Refusals`] and of nothing else: for the
//! guard lines of a group, for the functions that `use` names, and for the contexts
//! that a route or a guard reads (§12.6(2)). [`can_contain`] is not the question
//! there, since a set also has what the library throws, what is only stored, and
//! *any*. It is for the documented answers of a route, whose slots say what can be
//! thrown. The surface takes the slot of a route's body as it is, *any* included
//! (§9.8(1)).
//!
//! # Considered and rejected
//!
//! - **Going through [`Order::groups`], round by round.** A ring of n functions that
//!   throw n errors would take n rounds over n sets. Going on only from what is
//!   new in a set keeps the bound, but needs the marks above anyway, and then the
//!   order of the units does not matter: it is not read.
//! - **Joining sets.** `ErrorSet::add` sorts both lists anew. It is used by nobody
//!   here; each set is made once, when all that is in it is known, in the order of
//!   the errors.
//! - **A row of bits for each unit.** Four sets of up to [`MAX_ERROR_TYPES`] bits are
//!   2 KiB for a unit, and most units throw few errors. A set that grows by one
//!   error at a time, as in a ring, would be passed on as a whole each time.
//! - **One set for a unit, and `catch` as a list of what it takes, subtracted when the
//!   set is asked for.** A stream that leaves the operand, a `sudo` around a call
//!   and a policy that was only named need to know where an error came from.
//! - **Strongly connected components with one set for all of their units.** Two that
//!   call each other have different sets if one of them catches.
//! - **Keeping later errors in the type of a stream.** It would say what a reader
//!   throws, but two streams of the same items would have two types.
//! - **Reading the slots of callees that are filled.** A second run would then say
//!   something else than the first where a body was changed between them.

mod alike;
mod facts;
mod flow;
mod known;
mod leaves;
mod refusals;
mod requires;
mod scopes;
mod sets;
#[cfg(test)]
mod tests;

pub use refusals::{Refusal, Refusals};

#[cfg(doc)]
use crate::calls::{Act, Place};
use crate::calls::{Calls, Gaps, Order};
use crate::hir::{BodyId, DefKind, ErrorSet, LambdaId, Program};
use crate::ty::DefId;
use ryo_base::{Diagnostic, codes};

/// What [`infer`] found.
#[derive(Debug, Default)]
pub struct Inferred {
    /// Of the bodies.
    pub bodies: Vec<(BodyId, ErrorSet)>,
    /// Of the lambdas.
    pub lambdas: Vec<(BodyId, LambdaId, ErrorSet)>,
    /// Of the `client` functions.
    pub clients: Vec<(DefId, ErrorSet)>,
}

impl Inferred {
    /// Fills `Slots::errors` and `ClientFnDecl::errors`, and no other slot.
    pub fn fill(self, program: &mut Program) {
        for (id, set) in self.bodies {
            program.body_mut(id).slots.errors = Some(set);
        }
        for (id, lambda, set) in self.lambdas {
            program.body_mut(id).lambda_slots_mut(lambda).errors = Some(set);
        }
        for (id, set) in self.clients {
            if let DefKind::ClientFn(client) = &mut program.def_mut(id).kind {
                client.errors = Some(set);
            }
        }
    }
}

/// Finds the error sets: of every body and lambda, also of those with error
/// nodes, and of every `client` function. No slot is read, and no other pass is
/// needed. The order is not needed either: see the notes of this module.
#[must_use]
pub fn infer(calls: &Calls<'_>, order: &Order) -> Inferred {
    let _ = order;
    sets::infer(calls)
}

/// How many error types a program may declare, beside those that the library
/// has. The sets of a program stay small by it (§1.4).
pub const MAX_ERROR_TYPES: usize = 4096;

/// The one rule on errors that needs no slot: a program with more than
/// [`MAX_ERROR_TYPES`] has one report, where the first is declared that does not
/// fit. [`infer`] takes each that does not for *any*. A `require` that says nothing
/// is left to [`check_bare_requires`].
#[must_use]
pub fn check(calls: &Calls<'_>) -> Vec<Diagnostic> {
    let program = calls.program();
    let too_many = known::first_too_many(program).map(|id| {
        let def = program.def(id);
        let at = def.name.map_or(def.span, |name| name.span);
        let message = format!("a program declares at most {MAX_ERROR_TYPES} error types");
        Diagnostic::new(codes::ERR0002, at, message).with_hint(
            "give one error type a field that tells its cases apart, in place of a type for each",
        )
    });
    too_many.into_iter().collect()
}

/// A `require` without `else` where no context is read (§9.5(3)). It reads
/// `Slots::contexts` and `Slots::policy_contexts`. A body in which one is
/// `None`, or that is among the gaps, is passed over.
///
/// One instance of a generic function that reads no context is enough for a
/// report, and further ones do not repeat it.
#[must_use]
pub fn check_bare_requires(calls: &Calls<'_>, gaps: &Gaps) -> Vec<Diagnostic> {
    requires::check(calls, gaps)
}

/// Whether something with this set can throw the error (§9.8(6)).
#[must_use]
pub fn can_contain(set: &ErrorSet, error: DefId) -> bool {
    set.any() || set.contains(error)
}
