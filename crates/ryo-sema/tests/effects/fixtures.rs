//! The programs of `hir::fixtures`: every slot against what `complete` fills
//! in, and the effects of the routes and jobs against a table that was made
//! from their sources alone.

use ryo_sema::calls::library::Library;
use ryo_sema::calls::{Calls, Order};
use ryo_sema::effects;
use ryo_sema::hir::fixtures::{self, Fixture};
use ryo_sema::hir::{
    BodyOwner, ContextRef, DefKind, ErrorSet, Parent, Program, RoutePath, Segment, Slots,
};
use ryo_sema::ty::{DefId, Id};
use ryo_sig::{Effect, Effects};
use std::collections::BTreeMap;

/// How many bodies and lambdas the three have.
const UNITS: usize = 339;

/// Sets the slots of all bodies and lambdas but those of errors, and those of
/// the `client` functions.
fn set_slots(
    program: &mut Program,
    slots: &dyn Fn(Option<ErrorSet>) -> Slots,
    client: Option<Effects>,
) {
    for id in program.bodies().ids() {
        let body = program.body_mut(id);
        body.slots = slots(body.slots.errors.take());
        for lambda in body.lambdas().ids() {
            let own = body.lambda_slots_mut(lambda);
            *own = slots(own.errors.take());
        }
    }
    for id in program.defs().ids() {
        if let DefKind::ClientFn(function) = &mut program.def_mut(id).kind {
            function.effects = client;
        }
    }
}

fn infer(program: &mut Program, fixture: &Fixture) {
    let library = Library::of_fixture(program, &fixture.library);
    let calls = Calls::new(program, &library);
    let inferred = effects::infer(&calls, &Order::of(&calls));
    inferred.fill(program);
}

/// Each slot that differs, with its unit.
fn differences(fixture: &Fixture, found: &Program, expected: &Program) -> Vec<String> {
    let mut all = Vec::new();
    let mut compare = |unit: &str, found: &Slots, expected: &Slots| {
        let pairs = [
            (
                "errors",
                format!("{:?}", found.errors),
                format!("{:?}", expected.errors),
            ),
            (
                "effects",
                format!("{:?}", found.effects),
                format!("{:?}", expected.effects),
            ),
            (
                "after_commit",
                format!("{:?}", found.after_commit),
                format!("{:?}", expected.after_commit),
            ),
            (
                "after_response",
                format!("{:?}", found.after_response),
                format!("{:?}", expected.after_response),
            ),
            (
                "contexts",
                format!("{:?}", found.contexts),
                format!("{:?}", expected.contexts),
            ),
            (
                "policy_contexts",
                format!("{:?}", found.policy_contexts),
                format!("{:?}", expected.policy_contexts),
            ),
            (
                "tables_read",
                format!("{:?}", found.tables_read),
                format!("{:?}", expected.tables_read),
            ),
            (
                "tables_written",
                format!("{:?}", found.tables_written),
                format!("{:?}", expected.tables_written),
            ),
            (
                "runs_sql",
                format!("{:?}", found.runs_sql),
                format!("{:?}", expected.runs_sql),
            ),
            (
                "can_wait",
                format!("{:?}", found.can_wait),
                format!("{:?}", expected.can_wait),
            ),
        ];
        for (slot, found, expected) in pairs {
            if found != expected {
                all.push(format!(
                    "{}, {unit}: {slot} is {found}, not {expected}",
                    fixture.name
                ));
            }
        }
    };
    let mut count = 0;
    for (id, body) in expected.bodies().iter() {
        let owner = match body.owner {
            BodyOwner::Def(def) => expected.types.path(def).to_owned(),
            BodyOwner::Site(site) => expected.types.label(site).to_owned(),
            BodyOwner::EntryDefault { entry, param } => {
                format!("{}, {param}", expected.types.show_entry(entry))
            }
        };
        let other = found.body(id);
        compare(&owner, &other.slots, &body.slots);
        for (lambda, own) in body.lambdas().iter() {
            let name = format!("{owner}, lambda {}", lambda.index());
            compare(&name, &other.lambda(lambda).slots, &own.slots);
        }
        count += 1 + body.lambdas().len();
    }
    assert!(count > 0);
    all
}

/// The answer is that of `complete`, a walk that shares nothing with this one,
/// from empty slots and from slots that are full of nonsense: none is read.
#[test]
fn every_slot_is_as_the_completed_fixtures_have_it() {
    let nonsense = |errors| Slots {
        errors,
        effects: Some(Effect::ALL.into_iter().collect()),
        after_commit: Some(Effects::NONE.with(Effect::Sh)),
        after_response: None,
        policy_contexts: Some(vec![ContextRef::Request; 3]),
        contexts: Some(vec![ContextRef::Def(DefId::new(0)), ContextRef::Request]),
        tables_read: Some(vec![DefId::new(7); 2]),
        tables_written: None,
        runs_sql: Some(true),
        can_wait: Some(true),
    };
    let nothing = |errors| Slots {
        errors,
        ..Slots::default()
    };
    let (mut units, mut all) = (0, Vec::new());
    for fixture in fixtures::all().into_iter().map(fixtures::complete) {
        let expected = &fixture.program;
        for (_, body) in expected.bodies().iter() {
            units += 1 + body.lambdas().len();
        }
        let mut empty = expected.clone();
        set_slots(&mut empty, &nothing, None);
        infer(&mut empty, &fixture);
        all.extend(differences(&fixture, &empty, expected));
        assert!(empty.defs() == expected.defs(), "the client functions");
        let mut full = expected.clone();
        let every = Effect::ALL.into_iter().collect();
        set_slots(&mut full, &nonsense, Some(every));
        infer(&mut full, &fixture);
        assert!(full.bodies() == empty.bodies(), "a slot was read");
        assert!(full.defs() == empty.defs(), "a slot was read");
    }
    assert_eq!(units, UNITS);
    assert!(all.is_empty(), "{}", all.join("\n"));
}

/// The path of a route, with those of its groups.
fn full_path(program: &Program, def: DefId) -> String {
    let own = |path: &RoutePath| {
        let segments = path.segments.iter().map(|segment| match segment {
            Segment::Literal { text, .. } => format!("/{text}"),
            Segment::Param { name, field } => {
                let field = field.map(|field| format!(".{}", program.types.text(field.symbol)));
                format!(
                    "/{{{}{}}}",
                    program.types.text(name.symbol),
                    field.unwrap_or_default()
                )
            }
            Segment::Rest(name) => format!("/{{{}...}}", program.types.text(name.symbol)),
        });
        segments.collect::<String>()
    };
    let (mut path, mut at) = (String::new(), def);
    loop {
        let def = program.def(at);
        path = match &def.kind {
            DefKind::Route(route) => own(&route.path),
            DefKind::Group(group) => group.path.as_ref().map(own).unwrap_or_default() + &path,
            _ => path,
        };
        match def.parent {
            Parent::Def(parent) => at = parent,
            Parent::Library(_) | Parent::Module(_) => return path,
        }
    }
}

/// Every route and job by its name, with the three sets that stand in its
/// slots.
fn of_routes_and_jobs(program: &Program) -> BTreeMap<String, [String; 3]> {
    let mut all = BTreeMap::new();
    for (_, body) in program.bodies().iter() {
        let BodyOwner::Def(def) = body.owner else {
            continue;
        };
        let name = match &program.def(def).kind {
            DefKind::Route(route) => {
                let verb = format!("{:?}", route.verb).to_lowercase();
                format!("{verb} {}", full_path(program, def))
            }
            DefKind::Job(_) => {
                let name = program.def(def).name.expect("a job has a name");
                format!("job {}", program.types.text(name.symbol))
            }
            _ => continue,
        };
        let slots = &body.slots;
        let sets = [slots.effects, slots.after_commit, slots.after_response];
        let sets = sets.map(|set| set.expect("it is filled").to_string());
        assert_eq!(all.insert(name, sets), None);
    }
    all
}

fn check_by_hand(fixture: Fixture, expected: &[(&str, &str, &str, &str)]) {
    let mut program = fixture.program.clone();
    infer(&mut program, &fixture);
    let expected: BTreeMap<String, [String; 3]> = expected
        .iter()
        .map(|&(name, now, commit, response)| {
            (name.to_owned(), [now, commit, response].map(str::to_owned))
        })
        .collect();
    let found = of_routes_and_jobs(&program);
    for (name, sets) in &found {
        assert_eq!(Some(sets), expected.get(name), "{}: {name}", fixture.name);
    }
    assert_eq!(found.len(), expected.len(), "{}", fixture.name);
}

/// Of a table with a policy for reading, whoever reads it reads the database
/// for the reader in the policy. An `insert` makes a key, which is `time`.
#[test]
fn the_reading_room_does_what_its_sources_say() {
    let none = "none";
    check_by_hand(
        fixtures::reading_room(),
        &[
            (
                "post /desk/loans",
                "db.read, db.write, emit, time",
                "emit",
                none,
            ),
            ("get /desk/loans/{loan}", "db.read", none, none),
            (
                "post /desk/loans/{loan}/fines",
                "db.read, db.write, time",
                none,
                none,
            ),
            (
                "put /desk/books/{book.isbn}",
                "db.read, db.write, time",
                none,
                none,
            ),
            // The id in the body is resolved, for loans have a policy.
            ("post /desk/remarks", "db.read, db.write, time", none, none),
            ("get /desk/remarks", "db.read", none, none),
            ("delete /desk/books/{book}", "db.read, db.write", none, none),
            ("get /desk/money", "db.read, time", none, none),
            // What `use` names is a function of its own.
            ("get /shelves", "db.read", none, none),
            ("get /books/{book}", "db.read", none, none),
            ("get /books/{book}/forms", "db.read", none, none),
            // A default asks for the day.
            ("get /me/loans", "db.read, time", none, none),
            (
                "post /me/loans/{loan}/renew",
                "db.read, db.write",
                none,
                none,
            ),
            ("patch /me/address", "db.read, db.write", none, none),
            ("get /door", none, none, none),
            ("post /door", "db.read, db.write, state.write", none, none),
            // A guard has slots of its own.
            ("delete /card/visit", "db.write", none, none),
            ("post /card/words", "db.read, db.write", none, "emit"),
            ("get /card/words", none, none, none),
            ("job remind", "db.read, emit", none, none),
            ("job sweep", "db.read, emit, time", none, none),
        ],
    );
}

/// No table of it has a policy.
#[test]
fn the_harbour_does_what_its_sources_say() {
    let none = "none";
    check_by_hand(
        fixtures::harbour(),
        &[
            ("get /api/berths", "db.read", none, none),
            ("get /api/visits", "db.read", none, none),
            (
                "post /api/berths/{berth}/visits",
                "db.read, db.write, publish, net.read, time",
                none,
                none,
            ),
            ("put /api/papers/{visit}", "db.read", none, none),
            ("patch /api/berths/{berth}", "db.read, db.write", none, none),
            (
                "delete /api/visits/{visit}",
                "db.read, db.write",
                none,
                none,
            ),
            ("get /papers/{path...}", "fs.read", none, none),
            ("get /open/{berth}", "db.read", none, none),
            ("get /tides", none, none, none),
            ("get /tides/{day}", "net.read", none, none),
            ("ws /live/berths/{berth}", "db.read, publish", none, none),
            ("job tidy", "db.read, db.write, emit", none, none),
            ("job draw", "sh", none, none),
        ],
    );
}
