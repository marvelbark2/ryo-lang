//! Where parameters come from, and how the routes are kept.

use super::{Route, Routes, fill_origins, origin};
use crate::hir::{DefKind, Origin, Program, Verb, fixtures};
use crate::ty::DefId;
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
    let given: Vec<Route> = routes(&fixture.program)
        .map(|(def, route)| Route {
            def,
            verb: route.verb,
            path: Vec::new(),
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
    let mut others = fixture.program.defs().ids().filter(|id| !ids.contains(id));
    assert!(others.all(|id| kept.get(id).is_none()));
}
