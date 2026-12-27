//! What each effect means for a route and for a transaction, and what is
//! written into a program.

mod first;
mod hostile;
mod idle_calls;
mod incomplete;
mod lab;
mod lost;
mod model;
mod pages;
mod random;
mod rules;
mod situations;
mod tree;
mod waits;

use crate as sema;

use super::{Inferred, can_wait, is_replayable, is_safe, unreplayable_effects, unsafe_effects};
use crate::calls::Calls;
use crate::calls::library::Library;
use crate::hir::{DefKind, Node, Program, Slots, fixtures};
use ryo_sig::{Effect, Effects};

/// Which effects a safe route can have, and which a transaction (§10.2).
#[test]
fn each_effect_is_as_the_table_says() {
    let both = [
        "db.read",
        "net.read",
        "state.read",
        "time",
        "fs.read",
        "env",
    ];
    let only_replayable = ["db.write", "emit", "publish", "net.idem"];
    let neither = ["net.write", "state.write", "fs.write", "sh"];
    let count = both.len() + only_replayable.len() + neither.len();
    assert_eq!(count, Effect::ALL.len());
    for effect in Effect::ALL {
        let slots = Slots {
            effects: Some(Effects::NONE.with(effect)),
            ..Slots::empty()
        };
        let name = effect.name();
        let answer = (is_safe(&slots), is_replayable(&slots));
        let expected = (
            Some(both.contains(&name)),
            Some(both.contains(&name) || only_replayable.contains(&name)),
        );
        assert_eq!(answer, expected, "{name}");
    }
}

/// What is left for the commit counts for a safe route and not for a
/// transaction, and what is left for the end of the response counts for neither
/// (§12.9(3), §19.4(3)).
#[test]
fn what_runs_later_counts_for_some_rules() {
    let [now, commit, response] = [Effect::Sh, Effect::NetWrite, Effect::FsWrite];
    let own = |effect| Effects::NONE.with(effect);
    let slots = Slots {
        effects: Some(own(now).with(Effect::Time)),
        after_commit: Some(own(commit).with(Effect::DbRead)),
        after_response: Some(own(response)),
        ..Slots::empty()
    };
    assert_eq!(unsafe_effects(&slots), Some(own(now).with(commit)));
    assert_eq!(unreplayable_effects(&slots), Some(own(now)));
    let only_later = Slots {
        effects: Some(Effects::NONE),
        ..slots.clone()
    };
    assert_eq!(is_safe(&only_later), Some(false));
    assert_eq!(is_replayable(&only_later), Some(true));
    // Nobody is told that something is safe of which nothing is known.
    for unknown in [
        Slots {
            effects: None,
            ..slots.clone()
        },
        Slots {
            after_commit: None,
            ..slots
        },
    ] {
        assert_eq!(unsafe_effects(&unknown), None);
        assert_eq!(is_safe(&unknown), None);
    }
    assert_eq!(is_replayable(&Slots::default()), None);
}

/// All slots but that of errors come from here, for each body, lambda and
/// client function.
#[test]
fn the_slots_are_filled_in_and_the_errors_stay() {
    let fixture = fixtures::complete(fixtures::harbour());
    let full = &fixture.program;
    let mut inferred = Inferred::default();
    // What is found, and a program that has only the errors.
    let mut program = full.clone();
    let without_errors = |slots: &Slots| Slots {
        errors: None,
        ..slots.clone()
    };
    let only_errors = |slots: &Slots| Slots {
        errors: slots.errors.clone(),
        ..Slots::default()
    };
    for (id, body) in full.bodies().iter() {
        inferred.bodies.push((id, without_errors(&body.slots)));
        program.body_mut(id).slots = only_errors(&body.slots);
        for (lambda, own) in body.lambdas().iter() {
            let found = without_errors(&own.slots);
            inferred.lambdas.push((id, lambda, found));
            *program.body_mut(id).lambda_slots_mut(lambda) = only_errors(&own.slots);
        }
    }
    let mut clients = 0;
    for (id, def) in full.defs().iter() {
        if let DefKind::ClientFn(client) = &def.kind {
            let effects = client.effects.expect("it is filled");
            inferred.clients.push((id, effects));
            if let DefKind::ClientFn(client) = &mut program.def_mut(id).kind {
                client.effects = None;
            }
            clients += 1;
        }
    }
    assert!(clients > 0);
    assert!(program.bodies() != full.bodies() && program.defs() != full.defs());
    inferred.fill(&mut program);
    assert!(program.bodies() == full.bodies());
    assert!(program.defs() == full.defs());
}

/// A slot that is not computed counts as one that can wait, and the slots of
/// what a node runs decide once they are.
#[test]
fn what_is_not_computed_can_wait() {
    let fixture = fixtures::complete(fixtures::harbour());
    let mut program = fixture.program.clone();
    let library = Library::of_fixture(&program, &fixture.library);
    let count = |program: &Program| {
        let calls = Calls::new(program, &library);
        let mut nodes = 0;
        for (id, body) in program.bodies().iter() {
            let exprs = body.exprs().ids().map(Node::Expr);
            nodes += exprs.filter(|&node| can_wait(&calls, id, node)).count();
        }
        nodes
    };
    let mut set = |waits: Option<bool>| {
        for id in fixture.program.bodies().ids() {
            let body = program.body_mut(id);
            body.slots.can_wait = waits;
            for lambda in fixture.program.body(id).lambdas().ids() {
                body.lambda_slots_mut(lambda).can_wait = waits;
            }
        }
        count(&program)
    };
    let (unknown, all, none) = (set(None), set(Some(true)), set(Some(false)));
    assert_eq!(unknown, all);
    assert!(none < all, "{none} of {all}");
}
