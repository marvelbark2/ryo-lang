//! The effects of §10.2, [`Effect`], and sets of them, [`Effects`], through
//! the crate's public API.

use std::collections::BTreeSet;

use ryo_sig::{Effect, Effects};

/// Every set of effects, with its members as a [`BTreeSet`]: the closed set
/// is small enough to try them all.
fn every_set() -> impl Iterator<Item = (Effects, BTreeSet<Effect>)> {
    (0u32..1 << Effect::ALL.len()).map(|mask| {
        let members: BTreeSet<Effect> = Effect::ALL
            .into_iter()
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) != 0)
            .map(|(_, e)| e)
            .collect();
        (members.iter().copied().collect(), members)
    })
}

#[test]
fn the_effects_are_the_closed_set_in_order() {
    let names: Vec<_> = Effect::ALL.iter().map(|e| e.name()).collect();
    assert_eq!(
        names,
        [
            "db.read",
            "db.write",
            "emit",
            "publish",
            "net.read",
            "net.idem",
            "net.write",
            "state.read",
            "state.write",
            "time",
            "fs.read",
            "fs.write",
            "sh",
            "env"
        ]
    );
    for e in Effect::ALL {
        assert_eq!(Effect::from_name(e.name()), Some(e));
        assert_eq!(e.to_string(), e.name());
    }
    assert!(Effect::ALL.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn only_the_exact_names_name_an_effect() {
    // Logging and metrics are no effects (§10.2), a family is no effect, and
    // the empty set's word is not a member.
    for other in [
        "",
        "none",
        "log",
        "metrics",
        "db",
        "net",
        "state",
        "fs",
        "db.",
        "DB.READ",
        "Time",
        " env",
        "env ",
        "db.read, env",
        "db_read",
        "DbRead",
    ] {
        assert_eq!(Effect::from_name(other), None, "{other:?}");
    }
}

#[test]
fn effect_sets() {
    let s: Effects = [Effect::Env, Effect::DbRead, Effect::Env]
        .into_iter()
        .collect();
    assert_eq!(s.len(), 2);
    assert!(s.contains(Effect::Env) && s.contains(Effect::DbRead));
    assert!(!s.contains(Effect::Time));
    assert_eq!(s.iter().collect::<Vec<_>>(), [Effect::DbRead, Effect::Env]);
    assert_eq!(s.to_string(), "db.read, env");
    assert_eq!(Effects::NONE.to_string(), "none");
    assert!(Effects::NONE.is_empty());
    assert_eq!(Effects::default(), Effects::NONE);
    let all: Effects = Effect::ALL.into_iter().collect();
    assert_eq!(all.len(), 14);
    assert_eq!(s.union(all), all);
    assert_eq!(format!("{s:?}"), "{DbRead, Env}");
}

#[test]
fn every_set_holds_exactly_its_members() {
    let mut distinct = BTreeSet::new();
    for (set, members) in every_set() {
        assert!(set.iter().eq(members.iter().copied()), "{members:?}");
        assert_eq!(set.len(), members.len());
        assert_eq!(set.is_empty(), members.is_empty());
        for e in Effect::ALL {
            assert_eq!(set.contains(e), members.contains(&e), "{e} in {members:?}");
            let mut more = members.clone();
            more.insert(e);
            assert!(set.with(e).iter().eq(more), "{members:?} with {e}");
        }
        distinct.insert(set.to_string());
    }
    // No two sets are written alike.
    assert_eq!(distinct.len(), 1 << 14);
}

#[test]
fn a_union_holds_the_members_of_both() {
    // Every pair of sets of at most two effects, each set also with its
    // complement.
    let all: BTreeSet<Effect> = Effect::ALL.into_iter().collect();
    let sets: Vec<(Effects, BTreeSet<Effect>)> = every_set()
        .filter(|(_, m)| m.len() <= 2 || m.len() + 2 >= all.len())
        .collect();
    for (a, in_a) in &sets {
        for (b, in_b) in &sets {
            let union = a.union(*b);
            assert!(union.iter().eq(in_a.union(in_b).copied()));
            assert_eq!(union, b.union(*a));
        }
    }
}

#[test]
fn a_set_is_written_and_read_back_by_the_names() {
    for (set, _) in every_set().filter(|(s, _)| !s.is_empty()) {
        let text = set.to_string();
        let read: Option<Effects> = text.split(", ").map(Effect::from_name).collect();
        assert_eq!(read, Some(set), "{text}");
    }
}

#[test]
fn a_set_takes_two_bytes() {
    assert_eq!(std::mem::size_of::<Effects>(), 2);
}
