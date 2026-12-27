//! What a route has of the functions in its options, above all of those that
//! make a page of an error (§12.8, §13.6(3)).

use super::lab::{Lab, set};
use super::tree::{Pen, Piece, World};
use crate::calls::{Gaps, Order, Unit};
use crate::effects::{self, Part, Paths, Step};
use crate::hir::{
    BodyKind, BodyOwner, ContextRef, DefKind, ExprId, ExprKind, GroupDecl, GroupMember, ItRole,
    LiteralKind, LocalOrigin, NameRef, OptionDecl, Parent, RouteDecl, Slots, Subject, Verb,
    Visibility,
};
use crate::ty::{DefId, EntryRef, SiteId, Ty};
use ryo_sig::{Effect, Effects};

const NONE: &str = "none";

/// Where a page can stand: the option, the verb of the route, and whether the
/// group around the route has the option and not the route itself.
const PAGES: [(&str, Verb, bool); 3] = [
    ("error_page", Verb::Get, false),
    ("error_page", Verb::Get, true),
    ("invalid", Verb::Post, false),
];

/// When something is done, by the entry that is given a block for it.
const TIMES: [(Option<&str>, Part); 3] = [
    (None, Part::Effects),
    (Some("after_commit"), Part::AfterCommit),
    (Some("after_response"), Part::AfterResponse),
];

/// Routes in a group, all with their options in the order of their names.
struct Grouped {
    of_group: Vec<SiteId>,
    routes: Vec<(DefId, Vec<SiteId>)>,
}

/// A group with routes in it. The bodies of these and the values of all options
/// are still to be drawn.
fn grouped(w: &mut World, of_group: &[&str], routes: &[(Verb, &[&str])]) -> Grouped {
    let sites = |options: &[OptionDecl]| options.iter().map(|one| one.site).collect();
    let group = w.define_unnamed();
    let options: Vec<OptionDecl> = of_group
        .iter()
        .map(|name| w.option_of(group, name))
        .collect();
    let of_group = sites(&options);
    let mut made = Vec::new();
    for &(verb, names) in routes {
        let span = w.span();
        let route =
            w.p.def(Parent::Def(group), None, "", span, Visibility::Module);
        let options: Vec<OptionDecl> = names.iter().map(|name| w.option_of(route, name)).collect();
        made.push((route, sites(&options)));
        let decl = RouteDecl {
            verb,
            path: w.path(),
            params: Vec::new(),
            options,
            handler: None,
        };
        w.p.set_kind(route, DefKind::Route(decl));
    }
    let decl = GroupDecl {
        path: None,
        options,
        members: made.iter().map(|&(def, _)| GroupMember::Def(def)).collect(),
    };
    w.p.set_kind(group, DefKind::Group(decl));
    Grouped {
        of_group,
        routes: made,
    }
}

fn handler(w: &mut World, route: DefId, draw: impl FnOnce(&mut Pen<'_>) -> ExprId) {
    w.body(BodyOwner::Def(route), BodyKind::Route, Ty::VOID, draw);
}

/// The value of an option that is a function.
fn page(w: &mut World, option: SiteId, draw: impl FnOnce(&mut Pen<'_>) -> ExprId) {
    let ty = w.thunk();
    w.body(BodyOwner::Site(option), BodyKind::Option, ty, draw);
}

/// A route with one option, and where the option stands.
fn alone(w: &mut World, name: &str, verb: Verb, in_group: bool) -> (DefId, SiteId) {
    let names = [name];
    let (of_group, of_route): (&[&str], &[&str]) = match in_group {
        true => (&names, &[]),
        false => (&[], &names),
    };
    let made = grouped(w, of_group, &[(verb, of_route)]);
    let (route, own) = &made.routes[0];
    (
        *route,
        made.of_group.first().copied().unwrap_or_else(|| own[0]),
    )
}

/// Has the effect at once, or leaves it for later.
fn does(d: &mut Pen<'_>, effect: Effect, time: Option<&str>) -> ExprId {
    let Some(time) = time else {
        return d.does(effect);
    };
    let block = d.thunk(|d| d.does(effect));
    d.give("held", time, block)
}

/// The body of an option.
fn option(lab: &Lab, site: SiteId) -> Unit {
    let mut bodies = lab.program.bodies_of(BodyOwner::Site(site));
    Unit::Body(bodies.next().expect("it has a value"))
}

/// The function that is the value of an option.
fn function(lab: &Lab, site: SiteId) -> Unit {
    let Unit::Body(id) = option(lab, site) else {
        panic!("an option is a body");
    };
    let body = lab.program.body(id);
    match body.expr(body.root).kind {
        ExprKind::Lambda(lambda) => Unit::Lambda(id, lambda),
        ExprKind::Name(NameRef::Function { def, .. }) => Unit::Body(lab.body(def)),
        ref other => panic!("{other:?} is no function"),
    }
}

fn slots(lab: &Lab, unit: Unit) -> &Slots {
    match unit {
        Unit::Body(id) => &lab.program.body(id).slots,
        Unit::Lambda(id, lambda) => &lab.program.body(id).lambda(lambda).slots,
        _ => panic!("{unit:?} has no slots"),
    }
}

/// The way from a route to an effect in one of its slots.
fn way(lab: &Lab, paths: &Paths, route: DefId, part: Part) -> Vec<Step> {
    paths.steps(Unit::Body(lab.body(route)), part).collect()
}

/// That a route does nothing at any time, and no rule on effects can refuse it.
#[track_caller]
fn is_idle(lab: &Lab, route: DefId) {
    assert_eq!(lab.effects(route), [NONE; 3]);
    let slots = lab.slots(route);
    assert_eq!(slots.runs_sql, Some(false));
    assert_eq!(slots.can_wait, Some(false));
    assert_eq!(effects::unsafe_effects(slots), Some(Effects::NONE));
    assert_eq!(effects::unreplayable_effects(slots), Some(Effects::NONE));
}

// ── What a page does ───────────────────────────────────────────────────────

/// None of it is done by the route, whatever it is and whenever, for a page with
/// a name and one that is written there. It stays in the slots of the page, and
/// to find the value of the option does nothing.
#[test]
fn a_route_does_nothing_of_what_its_page_does() {
    let mut w = World::new();
    let mut all = Vec::new();
    for effect in Effect::ALL {
        for (time, part) in TIMES {
            for (name, verb, in_group) in PAGES {
                for has_name in [true, false] {
                    let named = format!("p{}", all.len());
                    let named = has_name.then(|| w.plain(&named, |d| does(d, effect, time)));
                    let (route, site) = alone(&mut w, name, verb, in_group);
                    handler(&mut w, route, |d| d.nothing());
                    page(&mut w, site, |d| match named {
                        Some(def) => d.named(def),
                        None => d.thunk(|d| does(d, effect, time)),
                    });
                    all.push((route, site, effect, part));
                }
            }
        }
    }
    assert_eq!(all.len(), 14 * 3 * 3 * 2);
    let lab = Lab::new(w);
    assert_eq!(lab.check(), []);
    let calls = lab.calls();
    let paths = Effect::ALL.map(|effect| (effect, Paths::of(&calls, effect)));
    for (route, site, effect, part) in all {
        is_idle(&lab, route);
        let page = function(&lab, site);
        let own = Some(Effects::NONE.with(effect));
        assert_eq!(part.of(slots(&lab, page)), own, "{effect}, {part:?}");
        let (_, paths) = paths.iter().find(|one| one.0 == effect).expect("each has");
        assert!(paths.end(page, part).is_some(), "{effect}, {part:?}");
        for part in Part::ALL {
            assert_eq!(way(&lab, paths, route, part), [], "{effect}, {part:?}");
        }
    }
}

/// Nor is the page's `sql` run by the route. That of the handler is.
#[test]
fn a_route_does_not_run_the_sql_of_its_page() {
    fn run(d: &mut Pen<'_>) -> ExprId {
        let def = d.w.sql;
        let ty = d.w.p.types_mut().declared(def, &[]);
        let literal = d.literal(ty, LiteralKind::Sql, "sql\"x\"");
        let run = d.operation(Subject::Value(literal), "run", Vec::new(), Ty::INT);
        d.all(vec![run])
    }
    let mut w = World::new();
    let named = w.plain("asks", run);
    let mut all = Vec::new();
    for (name, verb, in_group) in PAGES {
        for own in [false, true] {
            let (route, site) = alone(&mut w, name, verb, in_group);
            handler(&mut w, route, |d| if own { run(d) } else { d.nothing() });
            page(&mut w, site, |d| d.named(named));
            all.push((route, own));
        }
    }
    let lab = Lab::new(w);
    assert_eq!(lab.slots(named).runs_sql, Some(true));
    for (route, own) in all {
        match own {
            true => assert_eq!(lab.slots(route).runs_sql, Some(true)),
            false => is_idle(&lab, route),
        }
    }
}

/// A function that has no body here to ask.
#[derive(Clone, Copy)]
enum Other {
    Entry(EntryRef),
    Client(DefId),
    /// This one by way of a name, so that it may be any function of its type.
    Bound(DefId),
}

impl Other {
    fn draw(self, d: &mut Pen<'_>) -> ExprId {
        match self {
            Other::Entry(entry) => d.named_entry(entry),
            Other::Client(def) => d.named(def),
            Other::Bound(def) => {
                let name = d.named(def);
                let (bound, local) = d.bind(name);
                let value = d.local(local);
                d.block(vec![Piece::Stmt(bound)], Some(value))
            }
        }
    }
}

/// The same for a page that comes from the library or from a client, and for an
/// option that does not say which function it yields. In another option each of
/// them counts.
#[test]
fn a_page_need_not_be_a_function_of_the_program() {
    let mut w = World::new();
    let entry = w.doer(Effect::Sh);
    let send = w.client(None, &[(Verb::Post, None)])[0];
    let stores = w.plain("stores", |d| d.does(Effect::DbWrite));
    let values = [
        (Other::Entry(entry), Effect::Sh),
        (Other::Client(send), Effect::NetWrite),
        (Other::Bound(stores), Effect::DbWrite),
    ];
    let mut all = Vec::new();
    for (value, effect) in values {
        for (name, verb, in_group) in PAGES {
            let (route, site) = alone(&mut w, name, verb, in_group);
            handler(&mut w, route, |d| d.nothing());
            page(&mut w, site, |d| value.draw(d));
            all.push((route, None));
        }
        let (route, site) = alone(&mut w, "rate_limit", Verb::Get, false);
        handler(&mut w, route, |d| d.nothing());
        page(&mut w, site, |d| value.draw(d));
        all.push((route, Some(effect)));
    }
    let lab = Lab::new(w);
    for (route, effect) in all {
        match effect {
            None => is_idle(&lab, route),
            Some(effect) => {
                let slots = lab.slots(route);
                assert!(slots.effects.is_some_and(|all| all.contains(effect)));
                assert_eq!(lab.effects(route)[1..], [NONE; 2]);
            }
        }
    }
}

/// What the handler does as well is done by the route, and the way that a report
/// shows is that of the handler, even if the one through the page is shorter.
#[test]
fn a_function_of_both_counts_for_the_handler() {
    let effect = Effect::NetWrite;
    let mut w = World::new();
    let mut all = Vec::new();
    for (time, part) in TIMES {
        let both = w.plain(&format!("both{}", all.len()), |d| does(d, effect, time));
        let between = w.plain(&format!("between{}", all.len()), |d| {
            d.call_def(both, Vec::new())
        });
        for (name, verb, in_group) in PAGES {
            for (called, length) in [(both, 2), (between, 3)] {
                let (route, site) = alone(&mut w, name, verb, in_group);
                handler(&mut w, route, |d| d.call_def(called, Vec::new()));
                page(&mut w, site, |d| d.named(both));
                all.push((route, called, part, length));
            }
        }
    }
    let lab = Lab::new(w);
    let paths = Paths::of(&lab.calls(), effect);
    for (route, called, part, length) in all {
        for other in Part::ALL {
            let expected = match other == part {
                true => Effects::NONE.with(effect),
                false => Effects::NONE,
            };
            assert_eq!(other.of(lab.slots(route)), Some(expected), "{other:?}");
        }
        let steps = way(&lab, &paths, route, part);
        // In a function that leaves it for later the block is one more step.
        let length = length + usize::from(part != Part::Effects);
        assert_eq!(steps.len(), length, "{steps:?}");
        assert!(steps[0].node.is_some(), "the way begins in the handler");
        assert_eq!(steps[0].to, Some(Unit::Body(lab.body(called))));
    }
}

/// The page can be the very entry or client function that the handler reaches by a
/// function of its own. The way is that of the handler again, not the shorter one.
#[test]
fn a_way_to_an_entry_does_not_lead_through_the_page() {
    let mut w = World::new();
    let entry = w.doer(Effect::Sh);
    let send = w.client(None, &[(Verb::Post, None)])[0];
    let mut all = Vec::new();
    for (value, effect) in [
        (Other::Entry(entry), Effect::Sh),
        (Other::Client(send), Effect::NetWrite),
    ] {
        let does_it = w.plain(&format!("does_it{}", all.len()), |d| d.does(effect));
        for (name, verb, in_group) in PAGES {
            let (route, site) = alone(&mut w, name, verb, in_group);
            handler(&mut w, route, |d| d.call_def(does_it, Vec::new()));
            page(&mut w, site, |d| value.draw(d));
            all.push((route, does_it, effect));
        }
    }
    let lab = Lab::new(w);
    for (route, called, effect) in all {
        let steps = way(&lab, &Paths::of(&lab.calls(), effect), route, Part::Effects);
        assert_eq!(steps.len(), 2, "{steps:?}");
        assert!(steps[0].node.is_some(), "the way begins in the handler");
        assert_eq!(steps[0].to, Some(Unit::Body(lab.body(called))));
    }
}

/// One function that makes the page and is given for a `rate_limit` too counts there,
/// whichever of the two options comes first.
#[test]
fn a_page_that_another_option_has_too_counts_for_that() {
    let effect = Effect::Emit;
    let mut w = World::new();
    let both = w.plain("both", |d| d.does(effect));
    let mut all = Vec::new();
    for names in [["error_page", "rate_limit"], ["rate_limit", "error_page"]] {
        let made = grouped(&mut w, &[], &[(Verb::Get, &names)]);
        let (route, ref sites) = made.routes[0];
        handler(&mut w, route, |d| d.nothing());
        for &site in sites {
            page(&mut w, site, |d| d.named(both));
        }
        all.push(route);
    }
    let lab = Lab::new(w);
    let paths = Paths::of(&lab.calls(), effect);
    for route in all {
        assert_eq!(lab.slots(route).effects, Some(set(&[effect])));
        let steps = way(&lab, &paths, route, Part::Effects);
        assert_eq!(steps.len(), 2, "{steps:?}");
        assert_eq!(steps[0].node, None, "the way begins in the header");
    }
}

// ── What a page reads ──────────────────────────────────────────────────────

/// All that a page reads the route can read: a context may refuse the caller. The
/// tables come with it, those that it writes too. What the context does counts no
/// more than what the page does.
#[test]
fn a_route_can_read_what_its_page_reads() {
    let mut w = World::new();
    let [note, log, session] = ["Note", "Log", "Session"].map(|name| w.define(name));
    let [policy, _] = w.table(note, [true, false]);
    w.table(log, [false; 2]);
    w.table(session, [false; 2]);
    let [user, org] = ["user", "org"].map(|name| w.context(name));
    w.draw_context(user, |d| {
        let count = d.count(session, "count");
        let yes = d.yes();
        d.with_value(vec![count], Some(yes))
    });
    w.draw_context(org, |d| {
        let look = d.does(Effect::FsRead);
        let yes = d.yes();
        d.with_value(vec![look], Some(yes))
    });
    let row = w.p.types_mut().declared(note, &[]);
    let owner = BodyOwner::Site(policy.expect("it has one"));
    w.body(owner, BodyKind::Policy, Ty::BOOL, |d| {
        d.param("it", row, LocalOrigin::It(ItRole::PolicyRow));
        d.context(org)
    });
    let shows = |d: &mut Pen<'_>| {
        let name = d.context(user);
        let count = d.count(note, "count");
        let gone = d.of_table(log, "delete", Vec::new(), Ty::INT);
        d.all(vec![name, count, gone])
    };
    let named = w.plain("shows", shows);
    let mut all = Vec::new();
    for (name, verb, in_group) in PAGES {
        for form in 0..3 {
            let (route, site) = alone(&mut w, name, verb, in_group);
            handler(&mut w, route, |d| d.nothing());
            page(&mut w, site, |d| match form {
                0 => d.named(named),
                1 => d.thunk(shows),
                _ => Other::Bound(named).draw(d),
            });
            all.push(route);
        }
    }
    let lab = Lab::new(w);
    let does = set(&[Effect::DbRead, Effect::DbWrite, Effect::FsRead]);
    assert_eq!(lab.slots(named).effects, Some(does));
    assert_eq!(all.len(), 9);
    for route in all {
        is_idle(&lab, route);
        let slots = lab.slots(route);
        assert_eq!(slots.contexts, Some(vec![ContextRef::Def(user)]));
        assert_eq!(slots.policy_contexts, Some(vec![ContextRef::Def(org)]));
        assert_eq!(slots.tables_read, Some(vec![note, log, session]));
        assert_eq!(slots.tables_written, Some(vec![log]));
    }
}

/// A route is asked for what is not known of its page: a context may be missing.
#[test]
fn a_gap_in_a_page_is_one_of_the_route() {
    let mut w = World::new();
    let broken = w.plain("broken", |d| {
        let refused = d.refused();
        d.dropped(refused)
    });
    let whole = w.plain("whole", |d| d.nothing());
    let routes = [broken, whole].map(|named| {
        let (route, site) = alone(&mut w, "error_page", Verb::Get, true);
        handler(&mut w, route, |d| d.nothing());
        page(&mut w, site, |d| d.named(named));
        route
    });
    let lab = Lab::new(w);
    let calls = lab.calls();
    let gaps = Gaps::of(&calls, &Order::of(&calls));
    let found = routes.map(|route| gaps.contains(Unit::Body(lab.body(route))));
    assert_eq!(found, [true, false]);
}

// ── Which page it is, and other options ────────────────────────────────────

/// The page of a group is that of each route without one of its own. `invalid`
/// on a group is no page of any route.
#[test]
fn a_route_has_one_page() {
    let mut w = World::new();
    let contexts = ["outer", "inner", "form"].map(|name| {
        let def = w.context(name);
        w.draw_context(def, |d| d.yes());
        def
    });
    let made = grouped(
        &mut w,
        &["error_page", "invalid"],
        &[
            (Verb::Post, &["error_page"]),
            (Verb::Post, &[]),
            (Verb::Ws, &[]),
        ],
    );
    for &(route, _) in &made.routes {
        handler(&mut w, route, |d| d.nothing());
    }
    let [outer, inner, form] = contexts;
    let sites = [made.of_group[0], made.routes[0].1[0], made.of_group[1]];
    for (site, context) in sites.into_iter().zip([outer, inner, form]) {
        page(&mut w, site, |d| {
            d.thunk(|d| {
                let read = d.context(context);
                let act = d.does(Effect::Emit);
                d.all(vec![read, act])
            })
        });
    }
    let lab = Lab::new(w);
    let found = made.routes.iter().map(|&(route, _)| {
        is_idle(&lab, route);
        lab.slots(route).contexts.clone().expect("it is filled")
    });
    let found: Vec<Vec<ContextRef>> = found.collect();
    let [outer, inner] = [outer, inner].map(ContextRef::Def);
    assert_eq!(found, [vec![inner], vec![outer], vec![]]);
}

/// The `key` of a `rate` runs in the turn of the request, so what it does is done
/// by the route, at each time, and a way leads to it.
#[test]
fn the_key_of_a_rate_counts_in_full() {
    let mut w = World::new();
    let user = w.context("user");
    w.draw_context(user, |d| d.yes());
    let mut all = Vec::new();
    for effect in [Effect::NetWrite, Effect::StateRead] {
        for (time, part) in TIMES {
            for in_group in [false, true] {
                let (route, site) = alone(&mut w, "rate_limit", Verb::Post, in_group);
                handler(&mut w, route, |d| d.nothing());
                let owner = BodyOwner::Site(site);
                w.body(owner, BodyKind::Option, Ty::INT, |d| {
                    let key = d.thunk(|d| {
                        let read = d.context(user);
                        let act = does(d, effect, time);
                        d.all(vec![read, act])
                    });
                    let key = d.nullable(key);
                    let ty = d.ty(key);
                    let rate = d.w.entry("web_limits", "rate", &[ty], Ty::INT);
                    d.call_entry(rate, vec![key], Ty::INT)
                });
                all.push((route, site, effect, part));
            }
        }
    }
    let lab = Lab::new(w);
    for (route, site, effect, part) in all {
        let slots = lab.slots(route);
        for other in Part::ALL {
            let expected = match other == part {
                true => Effects::NONE.with(effect),
                false => Effects::NONE,
            };
            assert_eq!(other.of(slots), Some(expected), "{other:?}");
        }
        assert_eq!(slots.contexts, Some(vec![ContextRef::Def(user)]));
        let steps = way(&lab, &Paths::of(&lab.calls(), effect), route, part);
        assert_eq!(steps[0].node, None);
        let key = steps[0].to.expect("it goes on");
        assert!(matches!(key, Unit::Lambda(id, _) if Unit::Body(id) == option(&lab, site)));
    }
}
