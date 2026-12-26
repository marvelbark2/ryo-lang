//! Where parameters come from, how the routes are kept, and what is said of the
//! routes of whole programs.

use super::params::{Role, base, role, roles, short};
use super::{
    InForce, Piece, Route, RouteOption, Routes, Segment, check, fill_origins, origin, site_type,
};
use crate::hir::{BodyOwner, DefKind, Origin, Program, SiteKind, Verb, fixtures};
use crate::ty::{Condition, DefId, Ty, TyKind};
use std::collections::BTreeSet;
use std::mem::discriminant;

fn routes(program: &Program) -> impl Iterator<Item = (DefId, &crate::hir::RouteDecl)> {
    program
        .defs()
        .iter()
        .filter_map(|(id, def)| match &def.kind {
            DefKind::Route(route) => Some((id, route)),
            _ => None,
        })
}

/// One parameter of each kind, as somebody reads it in the source (§12.4).
#[test]
fn a_parameter_comes_from_where_its_header_says() {
    use Verb::{Delete, Get, Patch, Post, Put, Ws};
    let fixtures = [fixtures::harbour(), fixtures::reading_room()];
    let expected = [
        (Get, "harbour.get /tides/{day}", "day", Origin::Path),
        (
            Get,
            "harbour.get /papers/{path...}",
            "path",
            Origin::PathRest,
        ),
        (
            Delete,
            "harbour.group /api.delete /visits/{visit}",
            "visit",
            Origin::PathRow(None),
        ),
        (
            Get,
            "harbour.group /api.get /visits",
            "berth",
            Origin::QueryRow,
        ),
        (
            Ws,
            "harbour.group /live.ws /berths/{berth}",
            "conn",
            Origin::Connection,
        ),
        (Get, "harbour.get /open/{berth}", "token", Origin::LinkToken),
        (
            Post,
            "harbour.group /api.post /berths/{berth}/visits",
            "plan",
            Origin::RecordBody,
        ),
        (
            Get,
            "harbour.group /api.get /berths",
            "wanted",
            Origin::RecordQuery,
        ),
        (
            Put,
            "harbour.group /api.group /papers.put /{visit}",
            "data",
            Origin::RawBody,
        ),
        (
            Patch,
            "harbour.group /api.patch /berths/{berth}",
            "change",
            Origin::JsonBody,
        ),
        (
            Get,
            "harbour.group /api.get /visits",
            "days",
            Origin::QueryKey,
        ),
        // One that may be absent, and one of a request with a body.
        (Get, "reading_room.get /shelves", "shelf", Origin::QueryKey),
        (
            Post,
            "reading_room.desk.group /desk.post /loans/{loan}/fines",
            "days",
            Origin::QueryKey,
        ),
    ];
    for (verb, path, name, origin) in expected {
        let mut found = Vec::new();
        for fixture in &fixtures {
            let types = &fixture.program.types;
            for (id, route) in routes(&fixture.program) {
                for (n, param) in route.params.iter().enumerate() {
                    let is_it = types.path(id) == path && types.text(param.name.symbol) == name;
                    if is_it && route.verb == verb {
                        found.push(origin::of_param(&fixture.program, route, n));
                    }
                }
            }
        }
        assert_eq!(found, [origin], "{path}: {name}");
    }
    // By another key than its own, a row says which.
    let fixture = &fixtures[1];
    let isbn = routes(&fixture.program).find_map(|(id, route)| {
        let is_it = fixture
            .program
            .types
            .path(id)
            .ends_with("/books/{book.isbn}");
        is_it.then(|| origin::of_param(&fixture.program, route, 0))
    });
    let Some(Origin::PathRow(Some(field))) = isbn else {
        panic!("{isbn:?}");
    };
    assert_eq!(fixture.program.types.text(field), "isbn");
}

/// Where a record comes from is decided by the verb: a request that opens a
/// connection has no body, as little as that of a `get` (§12.4).
#[test]
fn a_record_comes_from_the_body_if_there_is_one() {
    use Verb::{Delete, Get, Patch, Post, Put, Ws};
    let fixture = fixtures::harbour();
    let types = &fixture.program.types;
    let is_it = |id| types.path(id) == "harbour.group /api.get /berths";
    let mut all = routes(&fixture.program);
    let (_, route) = all.find(|&(id, _)| is_it(id)).expect("it is there");
    let wanted = |name| types.text(name) == "wanted";
    let mut params = route.params.iter();
    let n = params.position(|param| wanted(param.name.symbol));
    let n = n.expect("it has the parameter");
    for verb in [Get, Ws, Post, Put, Patch, Delete] {
        let mut route = route.clone();
        route.verb = verb;
        let expected = match verb {
            Get | Ws => Origin::RecordQuery,
            Post | Put | Patch | Delete => Origin::RecordBody,
        };
        let found = origin::of_param(&fixture.program, &route, n);
        assert_eq!(found, expected, "{verb:?}");
    }
}

/// Every header gets them, over whatever stood there.
#[test]
fn the_origins_of_all_parameters_are_filled_in() {
    let mut kinds = Vec::new();
    for fixture in fixtures::all().into_iter().map(fixtures::complete) {
        let mut program = fixture.program.clone();
        let all: Vec<DefId> = routes(&program).map(|(id, _)| id).collect();
        for id in all {
            if let DefKind::Route(route) = &mut program.def_mut(id).kind {
                route
                    .params
                    .iter_mut()
                    .for_each(|param| param.origin = None);
            }
        }
        fill_origins(&mut program);
        for ((id, found), (_, expected)) in routes(&program).zip(routes(&fixture.program)) {
            assert_eq!(found, expected, "{}", program.types.path(id));
            for param in &found.params {
                let kind = discriminant(&param.origin.expect("it is filled"));
                if !kinds.contains(&kind) {
                    kinds.push(kind);
                }
            }
        }
    }
    // The fixtures have a parameter from each place that there is.
    assert_eq!(kinds.len(), 11);
}

/// They are kept by their definitions, however they are given, and each is
/// found by its own.
#[test]
fn a_route_is_found_by_its_definition() {
    let fixture = fixtures::harbour();
    // Each path is there twice.
    let word = |n: usize| (n / 2).to_string();
    let given: Vec<Route> = routes(&fixture.program)
        .enumerate()
        .map(|(n, (def, route))| Route {
            def,
            verb: route.verb,
            path: vec![Segment::Literal(word(n).into())],
            span: route.path.span,
            groups: Vec::new(),
            guards: Vec::new(),
            options: Vec::new(),
            is_public: false,
            is_safe: false,
            has_transaction: false,
            is_idempotent: false,
        })
        .collect();
    assert!(given.len() > 5);
    let ids: BTreeSet<DefId> = given.iter().map(|route| route.def).collect();
    let mut mixed = given.clone();
    mixed.reverse();
    mixed.swap(0, 3);
    let kept = Routes::new(mixed);
    assert!(
        kept.all()
            .iter()
            .map(|route| route.def)
            .eq(ids.iter().copied())
    );
    for route in &given {
        assert_eq!(kept.get(route.def), Some(route));
    }
    // A path leads to the first of its two routes by their definitions, and not
    // to the first that was given.
    for n in 0..given.len() {
        let led = kept.led(&[Piece::Literal(&word(n))]);
        assert_eq!(led.map(|led| led.route), Some(given[n / 2 * 2].def));
    }
    let mut others = fixture.program.defs().ids().filter(|id| !ids.contains(id));
    assert!(others.all(|id| kept.get(id).is_none()));
}

/// The headers of whole programs are right, and each route has all that is
/// written around it.
#[test]
fn the_routes_of_whole_programs() {
    for fixture in [fixtures::reading_room(), fixtures::harbour()] {
        let program = &fixture.program;
        let (all, reports) = check(program);
        let said: Vec<&str> = reports.iter().map(|one| one.message()).collect();
        assert_eq!(said, [""; 0], "{}", fixture.name);
        let written = routes(program).map(|(id, _)| id);
        assert!(all.all().iter().map(|route| route.def).eq(written));
        for route in all.all() {
            // The printed name of a route has its path in the parts of it.
            let path = program.types.path(route.def);
            assert_eq!(path.matches("group").count(), route.groups.len(), "{path}");
            let one = |option| route.options.iter().filter(move |one| one.option == option);
            for InForce { option, .. } in &route.options {
                let count = one(*option).count();
                assert!(
                    count == 1 || *option == RouteOption::Use,
                    "{path}: {option:?}"
                );
            }
        }
        let guarded = all.all().iter().filter(|route| !route.guards.is_empty());
        assert!(guarded.count() > 0, "{}", fixture.name);
    }
}

/// Mistakes that others report bring no more, and nothing stops the pass.
#[test]
fn the_routes_of_a_wrong_program() {
    let fixture = fixtures::leftovers();
    let (all, reports) = check(&fixture.program);
    assert_eq!(all.all().len(), routes(&fixture.program).count());
    for report in &reports {
        let is_own = report.rule().starts_with("R-12.") || report.rule() == "R-14.9-1";
        assert!(is_own, "{}: {}", report.rule(), report.message());
    }
}

/// A site is asked for the type that the finished program has there, and only
/// a site of a header is.
#[test]
fn a_site_is_asked_for_the_type_that_it_has() {
    let mut asked = 0;
    for fixture in fixtures::all() {
        let mut builder = fixture.program.clone().reopen();
        for site in fixture.program.sites().ids() {
            let own = fixture.program.sites()[site];
            let found = site_type(&mut builder, site);
            let types = builder.types();
            let is_header = matches!(
                fixture.program.def(own.owner).kind,
                DefKind::Route(_) | DefKind::Group(_)
            );
            let place = types.path(own.owner);
            if !is_header || !matches!(own.kind, SiteKind::Option(_) | SiteKind::Scope(_)) {
                assert_eq!(found, None, "{place}: {:?}", own.kind);
                continue;
            }
            let Some(body) = fixture.program.body_of(BodyOwner::Site(site), &[]) else {
                continue;
            };
            let body = &fixture.program.bodies()[body];
            let root = body.expr(body.root).ty;
            let (Some(found), false) = (found, root == crate::ty::Ty::ERROR) else {
                continue;
            };
            let (found, root) = (types.resolve(found), types.resolve(body.result));
            assert_eq!(
                types.show(found).to_string(),
                types.show(root).to_string(),
                "{place}"
            );
            asked += 1;
        }
    }
    assert!(asked > 20, "{asked}");
}

/// The shortest writing of a type is the same type, and only one with
/// refinements is written anew.
#[test]
fn the_shortest_writing_is_the_same_type() {
    let mut program = fixtures::reading_room().program;
    let mut all: Vec<Ty> = routes(&program)
        .flat_map(|(_, route)| route.params.iter().map(|param| param.ty.ty))
        .collect();
    all.extend([Ty::ERROR, Ty::STR, Ty::INT]);
    let types = &mut program.types;
    for ty in &all {
        assert_eq!(short(types, *ty), *ty, "{}", types.show(*ty));
    }
    let list = types.list(Ty::HTML);
    for (first, is_null) in [(Ty::STR, false), (list, false), (Ty::INT, true)] {
        let mut ty = first;
        for n in (1..200).rev() {
            let condition = Condition::Count {
                low: None,
                high: Some(n),
                inclusive: true,
            };
            ty = types.refined(ty, &[condition]);
        }
        if is_null {
            ty = types.nullable(ty);
        }
        let found = short(types, ty);
        assert!(types.same(found, ty));
        assert_eq!(types.is_nullable(found), is_null);
        let TyKind::Refined(inner, _) = types.kind(types.without_null(found)) else {
            panic!("{}", types.show(found));
        };
        assert_eq!(inner, first);
        assert!(types.same(base(types, ty), types.base(ty)));
    }
}

/// What a parameter is does not depend on how the header is gone through.
#[test]
fn a_role_is_that_of_the_whole_header() {
    let mut seen = 0;
    for fixture in fixtures::all() {
        for (id, route) in routes(&fixture.program) {
            for (n, found) in roles(&fixture.program, route).into_iter().enumerate() {
                if found != Role::Skipped {
                    let path = fixture.program.types.path(id);
                    let origin = origin::of_param(&fixture.program, route, n);
                    let whole = role(&fixture.program.types, route.params[n].ty.ty, origin);
                    assert_eq!(found, whole, "{path}: {n}");
                    seen += 1;
                }
            }
        }
    }
    assert!(seen > 30, "{seen}");
}
