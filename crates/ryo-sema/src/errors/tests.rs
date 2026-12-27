//! Whether a set has an error, and what is written into a program.

mod acts;
mod alike;
mod by_hand;
mod catches;
mod choices;
mod fold;
mod guards;
mod limits;
mod nodes;
mod policies;
mod random;
mod refusals;
mod refused;
mod requires;
mod rules;
mod runs;
mod wide;
mod world;

use super::{Inferred, can_contain};
use crate::hir::{DefKind, ErrorSet, LambdaId, Slots, fixtures};
use crate::ty::DefId;

/// A set with *any* has every error, also one that it does not name (§9.8(6)).
#[test]
fn any_is_every_error() {
    let program = fixtures::harbour().program;
    let mut errors = program.defs().iter();
    let mut error = || {
        let next = errors.find(|(_, def)| matches!(def.kind, DefKind::Error(_)));
        next.expect("the fixture has some").0
    };
    let (one, other) = (error(), error());
    let can = |set: &ErrorSet| [one, other].map(|error| can_contain(set, error));
    assert_eq!(can(&ErrorSet::new()), [false, false]);
    assert_eq!(can(&ErrorSet::of([one], false)), [true, false]);
    assert_eq!(can(&ErrorSet::of([one], true)), [true, true]);
    assert_eq!(can(&ErrorSet::of([], true)), [true, true]);
}

/// Each set comes to its own body, lambda or client function, and the slots
/// that another pass has filled stay as they are.
#[test]
fn the_sets_are_filled_in_and_nothing_else() {
    let fixture = fixtures::complete(fixtures::harbour());
    let before = &fixture.program;
    // Another set for each, so that none is taken for that of a neighbour.
    let ids: Vec<DefId> = before.defs().ids().collect();
    let mut count = 0;
    let mut next = || {
        count += 1;
        ErrorSet::of([ids[count % ids.len()]], count > ids.len())
    };
    let mut inferred = Inferred::default();
    for (id, body) in before.bodies().iter() {
        inferred.bodies.push((id, next()));
        for lambda in body.lambdas().ids() {
            inferred.lambdas.push((id, lambda, next()));
        }
    }
    for (id, def) in before.defs().iter() {
        if matches!(def.kind, DefKind::ClientFn(_)) {
            inferred.clients.push((id, next()));
        }
    }
    let Inferred {
        bodies,
        lambdas,
        clients,
    } = &inferred;
    let (bodies, lambdas, clients) = (bodies.clone(), lambdas.clone(), clients.clone());
    assert!(!lambdas.is_empty() && !clients.is_empty());
    let mut after = before.clone();
    inferred.fill(&mut after);
    let with = |slots: &Slots, errors: ErrorSet| Slots {
        errors: Some(errors),
        ..slots.clone()
    };
    for (id, set) in bodies {
        let expected = with(&before.body(id).slots, set);
        assert_eq!(after.body(id).slots, expected);
    }
    for (id, lambda, set) in lambdas {
        let of = |lambda: LambdaId| {
            (
                before.body(id).lambda(lambda),
                after.body(id).lambda(lambda),
            )
        };
        let (before, after) = of(lambda);
        assert_eq!(after.slots, with(&before.slots, set));
    }
    for (id, set) in clients {
        let (DefKind::ClientFn(before), DefKind::ClientFn(after)) =
            (&before.def(id).kind, &after.def(id).kind)
        else {
            panic!("it is a client function");
        };
        assert_eq!(after.errors, Some(set));
        assert_eq!(after.effects, before.effects);
    }
}
