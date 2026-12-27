//! The acts against the slots of the fixtures, which another walk has filled:
//! it goes up the trees and shares nothing with the one under test.
//!
//! The two agree for every body and lambda. Where the rules ask for another
//! answer than that walk gives, no fixture has a case, so nothing is left out
//! here; a program of its own shows each of them in `policies`, `rules` or
//! `situations`: a name given to what runs later, an option in force that has a
//! function, what is kept inside of a `sudo`, a default that a decoder runs or
//! that a `Deferred` leaves out, a function value that is handed on, and a
//! condition that waits for what it evaluates beforehand. A fixture that gets
//! such a case fails here, and then this walk is right and the slots are not.

use super::errors::Errors;
use super::fold::{Answer, Fold};
use super::world::{acts_of, decoded};
use crate::calls::library::{Library, library_def};
use crate::calls::order::each_use;
use crate::calls::{Act, Calls, Doer, Gaps, Known, Order, Place, Unit};
use crate::errors::can_contain;
use crate::hir::fixtures::{self, Fixture};
use crate::hir::{BodyOwner, DefKind, Program, ProgramBuilder, Slots};
use crate::ty::{EntryRef, Field, LibraryPart, Ty};
use ryo_sig::{Effects, Entry, Namespace};
use std::collections::{BTreeMap, BTreeSet};

/// How many bodies and lambdas the three fixtures have, so that no test here
/// passes over fewer of them than there are.
const UNITS: usize = 339;

/// The fixtures with all slots filled.
fn completed() -> impl Iterator<Item = Fixture> {
    fixtures::all().into_iter().map(fixtures::complete)
}

fn units(program: &Program) -> impl Iterator<Item = Unit> {
    program.bodies().iter().flat_map(|(id, body)| {
        let lambdas = body.lambdas().ids();
        let lambdas = lambdas.map(move |lambda| Unit::Lambda(id, lambda));
        std::iter::once(Unit::Body(id)).chain(lambdas)
    })
}

pub(super) fn slots(program: &Program, unit: Unit) -> &Slots {
    match unit {
        Unit::Body(id) => &program.body(id).slots,
        Unit::Lambda(id, lambda) => &program.body(id).lambda(lambda).slots,
        Unit::Values(_) | Unit::Decoder(_) => panic!("{unit:?} has no slots"),
    }
}

/// How a message names a unit: its fixture, whose body it is in, and which
/// lambda it is.
fn named(fixture: &Fixture, unit: Unit) -> String {
    let (Unit::Body(id) | Unit::Lambda(id, _)) = unit else {
        panic!("{unit:?} is in no body");
    };
    let program = &fixture.program;
    let owner = match program.body(id).owner {
        BodyOwner::Def(def) => program.types.path(def).to_owned(),
        BodyOwner::Site(site) => program.types.label(site).to_owned(),
        BodyOwner::EntryDefault { entry, param } => {
            format!("{}, {param}", program.types.show_entry(entry))
        }
    };
    let lambda = match unit {
        Unit::Lambda(_, lambda) => format!(", lambda {}", crate::ty::Id::index(lambda)),
        _ => String::new(),
    };
    format!("{}: {owner}{lambda}", fixture.name)
}

/// What the slots say.
pub(super) fn answer(slots: &Slots) -> Answer {
    fn set<T: Ord + Copy>(slot: Option<&Vec<T>>) -> BTreeSet<T> {
        let slot = slot.expect("the slot is filled");
        slot.iter().copied().collect()
    }
    Answer {
        effects: slots.effects.expect("the slot is filled"),
        after_commit: slots.after_commit.expect("the slot is filled"),
        after_response: slots.after_response.expect("the slot is filled"),
        contexts: set(slots.contexts.as_ref()),
        policy_contexts: set(slots.policy_contexts.as_ref()),
        read: set(slots.tables_read.as_ref()),
        written: set(slots.tables_written.as_ref()),
        sql: slots.runs_sql.expect("the slot is filled"),
        waits: slots.can_wait.expect("the slot is filled"),
    }
}

/// A node that can wait is one that waits by what the slots say of what it
/// runs, so whoever asks each node gets the answer of the unit.
#[test]
fn a_unit_waits_if_one_of_its_nodes_does() {
    let mut count = 0;
    for fixture in completed() {
        let program = &fixture.program;
        let library = Library::of_fixture(program, &fixture.library);
        let calls = Calls::new(program, &library);
        let known = |unit| calls.unit_can_wait(unit);
        for unit in units(program) {
            let (Unit::Body(body) | Unit::Lambda(body, _)) = unit else {
                continue;
            };
            let nodes = calls.unit_nodes(unit);
            let waits = nodes.iter().any(|&node| calls.waits(body, node, &known));
            assert_eq!(waits, known(unit), "{}", named(&fixture, unit));
            count += 1;
        }
    }
    assert_eq!(count, UNITS);
}

/// What the acts of a unit say, with the slots of what they run.
fn from_slots(calls: &Calls<'_>, unit: Unit) -> Answer {
    let program = calls.program();
    let mut found = Answer::default();
    let mut act = |act: &Act<'_>| {
        let (doer, place) = match act {
            Act::Does { effects, .. } => {
                found.effects = found.effects.union(*effects);
                return;
            }
            Act::Runs(doer) | Act::Names(doer) => (doer, None),
            Act::Given { place, what } => (what, Some(*place)),
            Act::Context(context) => {
                found.contexts.insert(*context);
                return;
            }
            Act::Reads(table) => {
                found.read.insert(*table);
                return;
            }
            Act::Writes(table) => {
                found.written.insert(*table);
                return;
            }
            Act::Policy { site, .. } => {
                for body in program.bodies_of(BodyOwner::Site(*site)) {
                    let policy = answer(&program.body(body).slots);
                    found.effects = found.effects.union(policy.effects);
                    found.policy_contexts.extend(&policy.contexts);
                    found.policy_contexts.extend(&policy.policy_contexts);
                    found.read.extend(&policy.read);
                }
                return;
            }
            Act::Sql => {
                found.sql = true;
                return;
            }
        };
        let mut pending = vec![doer.clone()];
        while let Some(doer) = pending.pop() {
            let mut other = match doer {
                Doer::Unit(Unit::Values(ty)) => {
                    pending.extend_from_slice(calls.values(ty));
                    continue;
                }
                Doer::Unit(Unit::Decoder(_)) => panic!("what it does stands in its place"),
                Doer::Unit(unit) => answer(slots(program, unit)),
                Doer::Entry { entry, .. } => Answer {
                    effects: calls.library().get(entry).expect("it is known").effects,
                    ..Answer::default()
                },
                Doer::Client(def) => {
                    let DefKind::ClientFn(client) = &program.def(def).kind else {
                        panic!("it is no client function");
                    };
                    Answer {
                        effects: client.effects.expect("the slot is filled"),
                        ..Answer::default()
                    }
                }
                Doer::Param(_) | Doer::Value => continue,
            };
            match place {
                Some(Place::AfterCommit) => {
                    other.after_commit = other.after_commit.union(other.effects);
                    other.effects = Effects::NONE;
                }
                Some(Place::AfterResponse) => {
                    let all = other.effects.union(other.after_commit);
                    other.after_response = other.after_response.union(all);
                    (other.effects, other.after_commit) = (Effects::NONE, Effects::NONE);
                }
                Some(Place::Page) => {
                    other.effects = Effects::NONE;
                    other.after_commit = Effects::NONE;
                    other.after_response = Effects::NONE;
                    other.sql = false;
                }
                _ => {}
            }
            found.effects = found.effects.union(other.effects);
            found.after_commit = found.after_commit.union(other.after_commit);
            found.after_response = found.after_response.union(other.after_response);
            found.contexts.extend(&other.contexts);
            found.policy_contexts.extend(&other.policy_contexts);
            found.read.extend(&other.read);
            found.written.extend(&other.written);
            found.sql |= other.sql;
        }
    };
    if let Unit::Body(body) = unit {
        decoded(calls, calls.header(body)).iter().for_each(&mut act);
    }
    decoded(calls, &acts_of(calls, unit))
        .iter()
        .for_each(&mut act);
    found
}

/// The slots of a unit are the union of what its acts say, looked up in the
/// slots of others. That is so where no `sudo` is in the unit and no policy is
/// off in it: a slot does not say which part of it one switches off.
#[test]
fn slots_are_the_union_of_the_acts() {
    let mut count = 0;
    for fixture in completed() {
        let program = &fixture.program;
        let library = Library::of_fixture(program, &fixture.library);
        let calls = Calls::new(program, &library);
        for unit in units(program) {
            let (body, lambda) = match unit {
                Unit::Body(body) => (body, None),
                Unit::Lambda(body, lambda) => (body, Some(lambda)),
                Unit::Values(_) | Unit::Decoder(_) => continue,
            };
            let mut nodes = calls.unit_nodes(unit).into_iter();
            let has_sudo = nodes.any(|node| {
                let acts = calls.acts(body, node).iter();
                let mut places = acts.filter_map(|act| match act {
                    Act::Given { place, .. } => Some(*place),
                    _ => None,
                });
                places.any(|place| place == Place::Sudo)
            });
            if has_sudo || calls.policies_are_off(body, lambda) {
                continue;
            }
            let name = named(&fixture, unit);
            let mut found = from_slots(&calls, unit);
            let expected = answer(slots(program, unit));
            found.waits = expected.waits;
            assert_eq!(found, expected, "{name}");
            count += 1;
        }
    }
    // The others have a `sudo` or are inside one, or are of tests.
    assert_eq!(count, 318);
}

/// The same for every unit, `sudo` and tests included, by a fold over the acts
/// alone.
#[test]
fn a_fold_over_the_acts_gives_the_slots() {
    let mut count = 0;
    for fixture in completed() {
        let program = &fixture.program;
        let library = Library::of_fixture(program, &fixture.library);
        let calls = Calls::new(program, &library);
        let fold = Fold::of(&calls);
        for unit in units(program) {
            let expected = answer(slots(program, unit));
            assert_eq!(fold.answer(unit), expected, "{}", named(&fixture, unit));
            count += 1;
        }
    }
    assert_eq!(count, UNITS);
}

/// The acts bring no error that a unit does not throw. What they lack, nodes
/// throw by themselves: that is for whoever computes the sets to add, and no
/// other error is missing.
#[test]
fn the_errors_of_the_acts_are_in_the_slots() {
    let (mut count, mut equal) = (0, 0);
    let mut missing = BTreeSet::new();
    for fixture in completed() {
        let program = &fixture.program;
        let library = Library::of_fixture(program, &fixture.library);
        let calls = Calls::new(program, &library);
        let forbidden = library_def(program, "Forbidden").expect("the fixtures have it");
        let errors = Errors::of(&calls, forbidden);
        for unit in units(program) {
            let name = named(&fixture, unit);
            let slot = slots(program, unit).errors.as_ref();
            let slot = slot.expect("the slot is filled");
            let found = errors.answer(unit);
            for &error in found.errors() {
                assert!(can_contain(slot, error), "{name}: {found:?}, not {slot:?}");
            }
            assert!(slot.any() || !found.any(), "{name}");
            let more = slot.errors().iter();
            let more = more.filter(|&&error| !can_contain(&found, error));
            missing.extend(more.map(|&error| program.types.path(error).to_owned()));
            count += 1;
            equal += usize::from(found == *slot);
        }
    }
    assert_eq!((count, equal), (UNITS, 300));
    let by_nodes = [
        "BadRequest",
        "Conflict",
        "Forbidden",
        "Invalid",
        "NotFound",
        "UnsupportedMediaType",
    ];
    assert_eq!(missing, by_nodes.map(String::from).into());
}

/// Whatever a unit uses is in its group or in an earlier one, and each unit is
/// in one group.
#[test]
fn what_a_unit_uses_comes_before_it() {
    for fixture in completed() {
        let program = &fixture.program;
        let library = Library::of_fixture(program, &fixture.library);
        let calls = Calls::new(program, &library);
        let order = Order::of(&calls);
        let mut places = BTreeMap::new();
        for (place, group) in order.groups().enumerate() {
            for &unit in group {
                assert_eq!(
                    places.insert(unit, place),
                    None,
                    "{unit:?} is in two groups"
                );
            }
        }
        for unit in units(program) {
            assert!(places.contains_key(&unit), "{}", named(&fixture, unit));
        }
        for (&unit, &place) in &places {
            each_use(&calls, unit, &mut |used| {
                let before = places.get(&used).copied();
                assert!(
                    before.is_some_and(|before| before <= place),
                    "{unit:?}: {used:?}"
                );
            });
        }
        // A group has units that use each other, and no more.
        for group in order.groups().filter(|group| group.len() > 1) {
            for &from in group {
                let mut seen = BTreeSet::from([from]);
                let mut pending = vec![from];
                while let Some(unit) = pending.pop() {
                    each_use(&calls, unit, &mut |used| {
                        if group.contains(&used) && seen.insert(used) {
                            pending.push(used);
                        }
                    });
                }
                assert_eq!(seen.len(), group.len(), "{group:?}");
            }
        }
    }
}

/// The order, the acts and the summaries are those of the program, whatever a
/// hash of its ids is: a table that knows other types before gives the same
/// program other numbers for them.
#[test]
fn the_same_program_has_the_same_order() {
    let shape = |fixture: &Fixture| {
        let program = &fixture.program;
        let library = Library::of_fixture(program, &fixture.library);
        let calls = Calls::new(program, &library);
        let order = Order::of(&calls);
        let shown = |unit: &Unit| match unit {
            Unit::Values(ty) => {
                let doers = calls.values(*ty).iter().map(|doer| match doer {
                    Doer::Unit(unit) => format!("{unit:?}"),
                    Doer::Entry { entry, .. } => program.types.show_entry(*entry),
                    other => format!("{other:?}"),
                });
                let doers: Vec<String> = doers.collect();
                format!("{}: {doers:?}", program.types.show(ty.as_ty()))
            }
            Unit::Decoder(id) => {
                let acts = calls.decoder(*id).iter().map(|act| match act {
                    Act::Runs(Doer::Unit(unit @ Unit::Body(_))) => named(fixture, *unit),
                    act => format!("{act:?}"),
                });
                format!("{id:?}: {:?}", acts.collect::<Vec<_>>())
            }
            unit => named(fixture, *unit),
        };
        let groups = order
            .groups()
            .map(|group| group.iter().map(shown).collect());
        groups.collect::<Vec<Vec<String>>>()
    };
    let again: Vec<_> = completed().map(|fixture| shape(&fixture)).collect();
    let first: Vec<_> = completed().map(|fixture| shape(&fixture)).collect();
    assert_eq!(first, again);
    let start = || {
        let mut p = ProgramBuilder::new();
        for name in ["one", "two", "three"] {
            let name = p.name(name);
            let types = p.types_mut();
            let list = types.list(Ty::TIME);
            let record = types.record(&[Field::required(name, list)]);
            types.function(&[record], Ty::BOOL);
        }
        p
    };
    let others = fixtures::all_from(&start)
        .into_iter()
        .map(fixtures::complete);
    let others: Vec<_> = others.map(|fixture| shape(&fixture)).collect();
    assert_eq!(first, others);
}

/// Nothing is unknown in the two programs without errors, and in the third one
/// it is what has an error and nothing else.
#[test]
fn only_what_has_an_error_is_a_gap() {
    for fixture in completed() {
        let program = &fixture.program;
        let library = Library::of_fixture(program, &fixture.library);
        let calls = Calls::new(program, &library);
        let gaps = Gaps::of(&calls, &Order::of(&calls));
        let found: BTreeSet<String> = units(program)
            .filter(|&unit| gaps.contains(unit))
            .map(|unit| named(&fixture, unit))
            .collect();
        let expected: &[&str] = match fixture.name {
            "leftovers" => &["get /lost", "broken", "guess"],
            _ => &[],
        };
        let expected = expected
            .iter()
            .map(|name| format!("leftovers: leftovers.{name}"));
        assert_eq!(found, expected.collect(), "{}", fixture.name);
    }
}

/// The entries that are there for tests alone say so (§29.6).
#[test]
fn the_entries_of_tests_are_marked() {
    let fixture = fixtures::reading_room();
    let types = &fixture.program.types;
    let library = Library::of_fixture(&fixture.program, &fixture.library);
    let mut marked = BTreeSet::new();
    for facts in &fixture.library {
        let info = library.get(facts.entry).expect("it is there");
        if info.is_test {
            marked.insert(types.show_entry(facts.entry));
        }
        assert_eq!(info.is_test, facts.is_test);
    }
    assert!(marked.contains("std.jobs.run_all"), "{marked:?}");
    assert!(!marked.contains("std.log.info"), "{marked:?}");
}

/// Each name that rules go by is one of an entry that the manifests have, and
/// no other entry is taken for one: a part that is renamed fails here, and not
/// in a program that commits too early.
#[test]
fn the_names_that_rules_know_are_in_the_manifests() {
    let manifests = ryo_sig::std_library().expect("they are well formed");
    let mut p = ProgramBuilder::new();
    let mut found = BTreeSet::new();
    for (id, entry) in manifests.entries() {
        let (part, label) = match id.part {
            Namespace::Module { path } => (LibraryPart::Module(p.name(path)), path),
            Namespace::Prelude { label } => (LibraryPart::Prelude(p.name(label)), label),
        };
        let named = EntryRef {
            part,
            name: p.name(id.name),
            overload: id.overload,
        };
        if let Some(known) = Known::of(p.types(), named) {
            // What it encodes has the type of its only type argument, so that
            // one says whether there may be markup in it.
            if let (Known::Encodes, Entry::Function(function)) = (known, entry) {
                let signature = function.signature();
                assert!(signature.starts_with("<T: encodable>("), "{signature}");
                assert_eq!(signature.matches(": T").count(), 1, "{signature}");
            }
            found.insert(format!("{label} {}: {known:?}", id.name));
        }
    }
    let expected = [
        "coll parallel_map: ParallelMap",
        "context with_context: WithContext",
        "forms Form.empty: EmptyForm",
        "held after_commit: AfterCommit",
        "held after_response: AfterResponse",
        "json decode: Decode",
        "json to_json: Encodes",
        "markup_json Json: Encodes",
        "once once: Once",
        "sockets each: Each",
        "sockets fold: Fold",
        "std.jobs run_all: RunAll",
        "std.log debug: Encodes",
        "std.log error: Encodes",
        "std.log info: Encodes",
        "std.log warn: Encodes",
        "stream stream: Stream",
        "streams collect: Collect",
        "streams filter: StreamStep",
        "streams map: StreamStep",
        "streams merge: StreamStep",
        "streams take: StreamStep",
        "sudo sudo: Sudo",
        "turns_app update: AtomUpdate",
        "tx transaction: Transaction",
    ];
    assert_eq!(found, expected.map(String::from).into());
}
