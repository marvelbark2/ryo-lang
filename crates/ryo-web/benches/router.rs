//! Finding a route among 2,000, and among 20. Run with
//! `cargo bench -p ryo-web --bench router`.
//!
//! The program has 200 resources of ten routes each, as an administration
//! has them. The requests of a group go through all resources in a scattered
//! order, so that neither the caches nor the branch predictor hold the answer.
//!
//! The plan's bound is for the groups `hit` and `hit_mixed`: at most 200 ns on
//! the reference machine for a path without escapes. The others stand beside
//! them, without a bound.

use std::hint::black_box;
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use ryo_http::api::Method;
use ryo_plan::Plans;
use ryo_plan::common::{Place, Setting, Verb};
use ryo_plan::examples::nursery;
use ryo_plan::id::RouteId;
use ryo_plan::route::Segment;
use ryo_web::router::{Found, Table, Target};

/// A name, what the request is, and the pattern below the resource.
const TEN: [(&str, Method, Verb, &str); 10] = [
    ("list", Method::Get, Verb::Get, ""),
    ("create", Method::Post, Verb::Post, ""),
    ("get", Method::Get, Verb::Get, "/{id}"),
    ("replace", Method::Put, Verb::Put, "/{id}"),
    ("change", Method::Patch, Verb::Patch, "/{id}"),
    ("delete", Method::Delete, Verb::Delete, "/{id}"),
    ("notes", Method::Get, Verb::Get, "/{id}/notes"),
    ("new_note", Method::Post, Verb::Post, "/{id}/notes"),
    ("note", Method::Get, Verb::Get, "/{id}/notes/{note}"),
    ("literal", Method::Get, Verb::Get, "/new"),
];

/// 200 names of six to 21 characters.
fn resources() -> Vec<String> {
    let owners = [
        "customer",
        "order",
        "product",
        "supplier",
        "warehouse",
        "invoice",
        "employee",
        "ticket",
        "campaign",
        "vehicle",
    ];
    let things = [
        "s",
        "-items",
        "-groups",
        "-addresses",
        "-contacts",
        "-prices",
        "-labels",
        "-documents",
        "-changes",
        "-settings",
        "-imports",
        "-exports",
        "-reports",
        "-reviews",
        "-limits",
        "-permissions",
        "-drafts",
        "-templates",
        "-events",
        "-totals",
    ];
    let names = owners
        .iter()
        .flat_map(|a| things.iter().map(move |b| format!("{a}{b}")));
    names.collect()
}

struct Program {
    plans: Plans,
    resources: Vec<String>,
}

impl Program {
    fn new(count: usize, hosts: &[&str]) -> Program {
        let nursery = nursery();
        let route = nursery.plans.route(nursery.trees).unwrap();
        let mut program = Program {
            plans: Plans::new(),
            resources: resources(),
        };
        program.resources.truncate(count);
        for (n, name) in program.resources.iter().enumerate() {
            for (_, _, verb, below) in TEN {
                let mut plan = route.clone();
                plan.verb = verb;
                let path = format!("{name}{below}");
                let mut inputs = 0..;
                let segments = path.split('/').map(|s| match s.starts_with('{') {
                    true => Segment::Param(inputs.next().unwrap()),
                    false => Segment::Literal(s.into()),
                });
                plan.endpoint.path = segments.collect();
                plan.endpoint.host = match hosts.is_empty() {
                    true => None,
                    false => Some(Setting::Known(hosts[n % hosts.len()].into())),
                };
                plan.place = Place::new("src/routes.ryo", n as u32, 0);
                program.plans.add(plan);
            }
        }
        program
    }

    fn table(&self) -> Table {
        Table::build(&self.plans, |_| None).unwrap()
    }

    /// The path for one of the ten, of a resource.
    fn path(&self, resource: usize, below: &str) -> String {
        let id = 10_000 + resource * 7919 % 90_000;
        let below = below
            .replace("{id}", &id.to_string())
            .replace("{note}", &(resource % 97).to_string());
        format!("/{}{below}", self.resources[resource])
    }
}

/// All numbers below `count`, far from the one before each.
fn scattered(count: usize) -> impl Iterator<Item = usize> {
    // A prime that divides no count here.
    (0..count).map(move |n| n * 1009 % count)
}

fn target(method: Method, path: &str) -> Target<'_> {
    Target {
        method,
        upgrade: false,
        host: "shop.example:8080",
        path,
        query: None,
    }
}

/// Times `find` over requests, one after the other.
fn time(c: &mut Criterion, group: &str, name: &str, table: &Table, requests: &[(Method, String)]) {
    let targets: Vec<Target<'_>> = requests.iter().map(|(m, path)| target(*m, path)).collect();
    let mut group = c.benchmark_group(group);
    group.warm_up_time(Duration::from_millis(500));
    group.measurement_time(Duration::from_secs(1));
    let mut all = targets.iter().cycle();
    group.bench_function(name, |b| {
        b.iter(|| {
            let target = all.next().unwrap();
            is_found(&table.find(black_box(target)))
        })
    });
    group.finish();
}

/// Whether it is a route. It looks at the answer, so that it has to be made.
fn is_found(found: &Found<'_, '_>) -> bool {
    matches!(black_box(found), Found::Route(..))
}

fn hits(c: &mut Criterion, group: &str, program: &Program, table: &Table) {
    let count = program.resources.len();
    let mut mixed = Vec::new();
    for (n, (name, method, _, below)) in TEN.into_iter().enumerate() {
        let mut requests = Vec::new();
        for resource in scattered(count) {
            let path = program.path(resource, below);
            // Each request finds the route that it is for.
            match table.find(&target(method, &path)) {
                Found::Route(RouteId(id), _) => assert_eq!(id as usize, resource * 10 + n),
                other => panic!("{path}: {other:?}"),
            }
            requests.push((method, path));
        }
        time(c, group, name, table, &requests);
        mixed.extend(requests);
    }
    let all: Vec<_> = scattered(mixed.len()).map(|n| mixed[n].clone()).collect();
    let bytes: usize = all.iter().map(|(_, path)| path.len()).sum();
    println!("{group}: {} bytes in a path on average", bytes / all.len());
    time(c, &format!("{group}_mixed"), "all_ten", table, &all);
}

fn benches(c: &mut Criterion) {
    let program = Program::new(200, &[]);
    let table = program.table();
    hits(c, "hit", &program, &table);

    let requests = |method: Method, below: &str| -> Vec<(Method, String)> {
        let resources = scattered(200);
        resources
            .map(|n| (method, program.path(n, below)))
            .collect()
    };
    let paths = [
        ("escape", Method::Get, "/a%20b"),
        ("not_found", Method::Get, "/{id}/nothing"),
        ("method_not_allowed", Method::Put, "/{id}/notes"),
        ("redirect", Method::Get, "/{id}/"),
    ];
    for (name, method, below) in paths {
        let requests = requests(method, below);
        time(c, "other", name, &table, &requests);
    }

    // The same with a rest parameter that takes what nothing else does.
    let mut with_rest = Program::new(200, &[]);
    let mut plan = with_rest.plans.route(RouteId(0)).unwrap().clone();
    plan.endpoint.path = [Segment::Rest(0)].into();
    with_rest.plans.add(plan);
    let table = with_rest.table();
    time(
        c,
        "other",
        "rest",
        &table,
        &requests(Method::Get, "/{id}/files/2026/12/a.pdf"),
    );

    // Each resource belongs to one of three hosts, and all are asked of one.
    let hosted = Program::new(200, &["a.example", "SHOP.example", "b.example"]);
    let table = hosted.table();
    let resources = scattered(200).filter(|n| n % 3 == 1);
    let requests: Vec<_> = resources
        .map(|n| (Method::Get, hosted.path(n, "/{id}")))
        .collect();
    let found = table.find(&target(Method::Get, &requests[0].1));
    assert!(is_found(&found), "{found:?}");
    time(c, "other", "hosts", &table, &requests);

    let small = Program::new(2, &[]);
    let table = small.table();
    hits(c, "of_20", &small, &table);
}

criterion_group!(router, benches);
criterion_main!(router);
