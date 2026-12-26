//! Large and hostile headers: the work grows with the program, no depth is
//! too large, and what is said of a mistake stays short.

#![forbid(unsafe_code)]

#[path = "routes_support.rs"]
mod support;

use ryo_base::{Diagnostic, Span, TextRange};
use ryo_sema::hir::{
    DefKind, GroupDecl, GroupMember, Parent, Program, RouteDecl, RoutePath, Segment, Verb,
    Visibility,
};
use ryo_sema::ty::{DefId, Name, SiteId};
use ryo_sema::web::routes::{self, MAX_SEGMENTS, Piece, Routes, check, fill_origins, site_type};
use std::fmt::Write;
use std::hint::black_box;
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

const SMALL: usize = 300;
/// How many times larger the large program is.
const TIMES: usize = 8;
/// How much longer it may take: three times what is right, for a machine that
/// has other work, and three eighths of the square, which would be 64.
const FACTOR: f64 = 24.0;
const ATTEMPTS: usize = 5;
/// The longest message, with names and types that have no end.
const MESSAGE: usize = 1200;

/// A program, whole, from a source without mistakes that others report.
fn whole(text: &str) -> Program {
    let mut draft = support::draft(text);
    assert_eq!(draft.earlier, [""; 0]);
    assert!(draft.marks.is_empty());
    let sites = draft.sites();
    let asked = sites
        .iter()
        .filter(|&&site| site_type(&mut draft.builder, site).is_some());
    let unknown = sites.len() - asked.count();
    assert!(
        unknown == 0 || text.contains("with {"),
        "only an option can be unknown"
    );
    let program = draft.finish(draft.builder.clone());
    let mut program = program.expect("the program is whole");
    fill_origins(&mut program);
    program
}

/// Checks on a stack on which nothing can go down thousands of levels.
fn on_a_small_stack(program: &Program) -> (Routes, Vec<Diagnostic>) {
    thread::scope(|scope| {
        let small = thread::Builder::new().stack_size(1 << 17);
        let run = small.spawn_scoped(scope, || check(program));
        run.expect("it starts").join().expect("it ends")
    })
}

const STEPS: [&str; 3] = ["`site_type`", "`fill_origins`", "`check`"];

/// What each of the steps takes at least, over all of a program.
fn best(program: &mut Program) -> [Duration; 3] {
    let mut builder = program.clone().reopen();
    let sites: Vec<SiteId> = program.sites().ids().collect();
    let mut least = [Duration::MAX; 3];
    for _ in 0..5 {
        let mut start = Instant::now();
        for &site in &sites {
            black_box(site_type(&mut builder, site));
        }
        let asked = start.elapsed();
        start = Instant::now();
        fill_origins(program);
        let filled = start.elapsed();
        start = Instant::now();
        let made = check(program);
        let checked = start.elapsed();
        drop(made);
        for (least, taken) in least.iter_mut().zip([asked, filled, checked]) {
            *least = taken.min(*least);
        }
    }
    least
}

/// Checks both sizes of a shape, and returns the reports of the large one.
/// Each step has to grow with the program by itself: a slow one could hide
/// what a fast one does.
#[track_caller]
fn grows(what: &str, shape: &dyn Fn(usize) -> String) -> Vec<Diagnostic> {
    let (mut small, mut large) = (whole(&shape(SMALL)), whole(&shape(SMALL * TIMES)));
    let (_, reports) = on_a_small_stack(&large);
    for report in &reports {
        let hints: usize = report.hints().iter().map(|hint| hint.len()).sum();
        let length = report.message().len() + hints;
        assert!(length < MESSAGE, "{what}: {length}: {}", report.message());
    }
    let mut factors = [f64::MAX; 3];
    for attempt in 0..ATTEMPTS {
        let (a, b) = (best(&mut small), best(&mut large));
        for (factor, (a, b)) in factors.iter_mut().zip(a.into_iter().zip(b)) {
            *factor = factor.min(b.as_secs_f64() / a.as_secs_f64().max(1e-6));
        }
        if factors.iter().all(|&factor| factor <= FACTOR) {
            eprintln!("{what}: {a:?}, {b:?}, {} reports", reports.len());
            return reports;
        }
        sleep(Duration::from_millis(300 * attempt as u64));
    }
    let slow = STEPS.iter().zip(factors);
    let slow = slow.filter(|&(_, factor)| factor > FACTOR);
    let slow: Vec<String> = slow
        .map(|(step, factor)| format!("{step} takes {factor:.1} times as long"))
        .collect();
    panic!("{what}, {TIMES} times the size: {}", slow.join(", "));
}

fn lines(count: usize, line: impl Fn(usize) -> String) -> String {
    (0..count).fold(String::new(), |mut text, n| {
        text.push_str(&line(n));
        text.push('\n');
        text
    })
}

#[test]
fn thousands_of_routes() {
    let reports = grows("each on its own", &|count| {
        lines(count, |n| {
            format!("get \"/a{n}/{{x}}/b\" (x: int) {{ \"\" }}")
        })
    });
    assert_eq!(reports.len(), 0);
    let reports = grows("all the same", &|count| {
        lines(count, |n| {
            format!("get \"/a/{{x{n}}}\" (x{n}: int) {{ \"\" }}")
        })
    });
    assert_eq!(reports.len(), SMALL * TIMES - 1);
    let first = reports[0].related()[0].span;
    assert!(reports.iter().all(|one| one.related()[0].span == first));
    let reports = grows("one group with many", &|count| {
        let guards = "require closed\n".repeat(3);
        let all = lines(count, |n| format!("post \"/a{n}\" {{ \"\" }}"));
        format!("let closed = true\ngroup \"/g\" with {{ public: closed }} {{\n{guards}{all}}}")
    });
    assert_eq!(reports.len(), 1, "the group is judged once");
}

#[test]
fn a_header_with_thousands_of_parts() {
    let reports = grows("segments", &|count| {
        let path: String = (0..count).fold(String::new(), |mut path, n| {
            let _ = write!(path, "/{{y{n}}}/{{y{n}}}");
            path
        });
        format!("get \"{path}\" (x: int) {{ \"\" }}")
    });
    // One for each up to the limit, and that of the limit.
    assert_eq!(reports.len(), MAX_SEGMENTS + 1);
    // As many names in the path as parameters, and as many that are not in it.
    let reports = grows("segments and parameters", &|count| {
        let path: String = (0..count).map(|n| format!("/{{x{n}}}")).collect();
        let all = (0..count).map(|n| format!("x{n}: int, y{n}: int"));
        let all = all.collect::<Vec<String>>().join(", ");
        format!("get \"{path}\" ({all}) {{ \"\" }}")
    });
    assert_eq!(reports.len(), 1);
    let params = |ty: &str, count: usize| -> String {
        let all = (0..count).map(|n| format!("x{n}: {ty}"));
        all.collect::<Vec<String>>().join(", ")
    };
    for (ty, right) in [
        ("stream<bytes>", 0),
        ("json", 1),
        ("{ a: int }", 1),
        ("html", 0),
        ("LinkToken", SMALL * TIMES),
    ] {
        let reports = grows(ty, &|count| {
            format!("post \"/a\" ({}) {{ \"\" }}", params(ty, count))
        });
        assert_eq!(reports.len(), SMALL * TIMES - right, "{ty}");
    }
    let reports = grows("options", &|count| {
        let all = (0..count).map(|n| format!("other{n}: 1"));
        let all = all.collect::<Vec<String>>().join(", ");
        format!("get \"/a\" with {{ {all} }} {{ \"\" }}\ngroup with {{ {all} }} {{ }}")
    });
    assert_eq!(reports.len(), 2 * SMALL * TIMES);
    // What `invalid` expects is found without going through the path for each
    // parameter.
    let reports = grows("a record and `invalid`", &|count| {
        let path: String = (0..count).map(|n| format!("/{{x{n}}}")).collect();
        let all = params("int", count);
        format!("post \"{path}\" ({all}, all: {{ a: int }}) with {{ invalid: [] }} {{ \"\" }}")
    });
    assert_eq!(reports.len(), 1);
}

/// Each route keeps the path of its groups, up to a limit.
#[test]
fn routes_do_not_pay_for_a_long_path_of_their_group() {
    let shape = |segments: usize, count: usize| {
        let routes = lines(count, |n| format!("get \"/b{n}\" {{ \"\" }}"));
        format!("group \"{}\" {{\n{routes}}}", "/a".repeat(segments))
    };
    let reports = grows("a group with as many segments as routes", &|count| {
        shape(count, count)
    });
    assert_eq!(reports.len(), 1);
    let reports = grows("a group with the longest path", &|count| {
        shape(MAX_SEGMENTS - 1, count)
    });
    assert_eq!(reports.len(), 0);
}

/// The types behind the parameters are looked at once, not for each route.
#[test]
fn routes_share_what_is_known_of_their_types() {
    let chain = |count: usize, last: &str| {
        let types = lines(count, |n| format!("type T{n} {{ a: T{} }}", n + 1));
        let routes = lines(count, |n| format!("post \"/a{n}\" (x: T{n}) {{ \"\" }}"));
        format!("{types}type T{count} {{ {last} }}\n{routes}")
    };
    let reports = grows("a chain of records", &|count| chain(count, "a: int"));
    assert_eq!(reports.len(), 0);
    let reports = grows("a chain with a wrong end", &|count| chain(count, "a: html"));
    assert_eq!(reports.len(), SMALL * TIMES);
    let reports = grows("a ring", &|count| chain(count, "a: T0?, b: html"));
    assert_eq!(reports.len(), SMALL * TIMES);
    // One type of many fields, at each route.
    let reports = grows("a wide record", &|count| {
        let fields = (0..count).map(|n| format!("f{n}: int"));
        let fields = fields.collect::<Vec<String>>().join(", ");
        let routes = lines(count, |n| {
            format!("post \"/a{n}\" (x: Wide) {{ \"\" }}\nget \"/{{x}}/a{n}\" (x: Wide) {{ \"\" }}")
        });
        format!("type Wide = {{ {fields}, last: html }}\n{routes}")
    });
    assert_eq!(reports.len(), 2 * SMALL * TIMES);
}

/// What a segment can give, and by which columns a row is found, is worked out
/// once for each type, and not for each route that has it in its path.
#[test]
fn routes_share_what_is_known_of_their_paths() {
    let reports = grows("a wide enum", &|count| {
        let cases: Vec<String> = (0..count).map(|n| format!("c{n}")).collect();
        let routes = lines(count, |n| {
            format!("get \"/a{n}/{{x}}\" (x: Wide) {{ \"\" }}")
        });
        format!("enum Wide {{ {} }}\n{routes}", cases.join(", "))
    });
    assert_eq!(reports.len(), 0);
    // The last case is what is wrong with it.
    let reports = grows("a wide enum that no segment gives", &|count| {
        let cases: Vec<String> = (0..count).map(|n| format!("c{n}")).collect();
        let routes = lines(count, |n| {
            format!("get \"/a{n}/{{x.y}}\" (x: Wide) {{ \"\" }}")
        });
        format!(
            "enum Wide {{ {}, last(n: int) }}\n{routes}",
            cases.join(", ")
        )
    });
    assert_eq!(reports.len(), SMALL * TIMES);
    // Each route has a column of its own, and there are more of them that no
    // route has.
    let reports = grows("a wide table", &|count| {
        let columns: Vec<String> = (0..4 * count)
            .map(|n| format!("c{n}: int unique"))
            .collect();
        let routes = lines(count, |n| {
            format!(
                "get \"/a{n}/{{x.c{}}}\" (x: Wide) {{ \"\" }}",
                3 * count + n
            )
        });
        format!("table Wide {{ {} }}\n{routes}", columns.join(", "))
    });
    assert_eq!(reports.len(), 0);
    let reports = grows("a wide table without the column", &|count| {
        let columns: Vec<String> = (0..4 * count).map(|n| format!("c{n}: int")).collect();
        let routes = lines(count, |n| {
            format!("get \"/a{n}/{{x.d{n}}}\" (x: Wide) {{ \"\" }}")
        });
        format!("table Wide {{ {} }}\n{routes}", columns.join(", "))
    });
    assert_eq!(reports.len(), SMALL * TIMES);
}

/// A type that refines a type that refines a third has no end of links, and no
/// route goes through them.
#[test]
fn routes_do_not_pay_for_a_chain_of_refinements() {
    // Half as many of each: the table of types keeps the conditions of all
    // links below at each link.
    let chain = |count: usize, first: &str, route: &dyn Fn(usize, &str) -> String| {
        let half = count / 2;
        let longest = 7 * half;
        let links = lines(half, |n| {
            format!(
                "type Link{n} = Link{}(..{})",
                n + 1,
                longest - 3 * (half - n)
            )
        });
        let routes = lines(half, |n| route(n, "Link0"));
        format!("{links}type Link{half} = {first}(..{longest})\n{routes}")
    };
    let all = SMALL * TIMES / 2;
    type Shape<'s> = (&'s str, &'s str, &'s dyn Fn(usize, &str) -> String, usize);
    let shapes: [Shape<'_>; 9] = [
        (
            "a segment",
            "str",
            &|n, link| format!("get \"/a{n}/{{x}}\" (x: {link}) {{ \"\" }}"),
            0,
        ),
        (
            "a rest",
            "str",
            &|n, link| format!("get \"/a{n}/{{x...}}\" (x: {link}) {{ \"\" }}"),
            0,
        ),
        (
            "a key of the query string",
            "int",
            &|n, link| format!("get \"/a{n}\" (x: {link}) {{ \"\" }}"),
            0,
        ),
        (
            "a key that can be absent",
            "int",
            &|n, link| format!("get \"/a{n}\" (x: {link}?) {{ \"\" }}"),
            0,
        ),
        (
            "each link at a route",
            "str",
            &|n, _| format!("get \"/a{n}/{{x}}\" (x: Link{n}, y: Link{n}) {{ \"\" }}"),
            0,
        ),
        (
            "a `ws` without a connection",
            "int",
            &|n, link| format!("ws \"/a{n}\" (x: {link}) {{ }}"),
            all,
        ),
        (
            "one that no request gives",
            "[html]",
            &|n, link| format!("get \"/a{n}\" (x: {link}?) {{ \"\" }}"),
            all,
        ),
        (
            "beside a record that is shown again",
            "str",
            &|n, link| {
                format!(
                    "post \"/a{n}\" (x: {link}, y: {{ a: int }}) with {{ invalid: [] }} \
                     {{ \"\" }}"
                )
            },
            0,
        ),
        (
            "the value of an option",
            "int",
            &|n, link| {
                let most = match n {
                    0 => format!("let most: {link} = 1\n"),
                    _ => String::new(),
                };
                format!("{most}get \"/a{n}\" with {{ max_body: most }} {{ \"\" }}")
            },
            0,
        ),
    ];
    for (what, first, route, wrong) in shapes {
        let reports = grows(what, &|count| chain(count, first, route));
        assert_eq!(reports.len(), wrong, "{what}");
    }
}

/// What a group says can be long, and a route does not read it again.
#[test]
fn routes_share_the_host_of_their_group() {
    let reports = grows("a long host", &|count| {
        let routes = lines(count / 4, |n| format!("get \"/a{n}\" {{ \"\" }}"));
        let host = "h".repeat(200 * count);
        format!("group with {{ host: \"{host}\" }} {{\n{routes}}}")
    });
    assert_eq!(reports.len(), 0);
}

/// A type that is written in place can have any number of parts, and a message
/// has room for few.
#[test]
fn a_wide_type_is_not_written_out() {
    let fields = (0..2000).map(|n| format!("f{n}: html"));
    let wide = fields.collect::<Vec<String>>().join(", ");
    let text = format!(
        "get \"/a\" (x: {{ {wide} }}) {{ \"\" }}\nget \"/{{x}}\" (x: {{ {wide} }}) {{ \"\" }}\n\
         get \"/b\" (x: [{{ {wide} }}]) {{ \"\" }}\nget \"/c\" (x: ({{ {wide} }}) -> int) {{ \"\" }}"
    );
    let (_, reports) = check(&whole(&text));
    let said: Vec<&str> = reports.iter().map(Diagnostic::message).collect();
    assert_eq!(
        said,
        [
            "no request can give `x: { … }` a value, for there is `html` in its type",
            "no segment of a path can be read as `x: { … }`",
            "no request can give `x: …` a value, for there is `html` in its type",
            "no request can give `x` a value of the type `(…) -> …`",
        ]
    );
}

#[test]
fn long_names_are_cut() {
    let long = "x".repeat(20_000);
    let text = format!(
        "table Shelf {{ {long}: int }}\ntype {} {{ a: html }}\n\
         get \"/{{{long}}}/{{shelf.{long}}}\" (shelf: Shelf) with {{ {long}: 1 }} {{ \"\" }}\n\
         post \"/{{{long}}}\" ({long}: {}) {{ \"\" }}\n\
         group \"/{{{long}}}\" with {{ {long}: 1 }} {{ }}\n\
         get \"/a\" with {{ host: \":{}\" }} {{ \"\" }}\n\
         get \"/b\" (y: {{ {long}: html }}, z: () -> {{ {long}: int }}) {{ \"\" }}",
        "X".repeat(20_000),
        "X".repeat(20_000),
        "8".repeat(20_000),
    );
    let (_, reports) = check(&whole(&text));
    assert_eq!(reports.len(), 9);
    for report in &reports {
        assert!(report.message().len() < MESSAGE, "{}", report.message());
    }
}

/// How many groups stand in each other, more than a source can have.
const DEPTH: usize = 4000;

/// A nest of so many groups, and what the check says of it.
struct Nest {
    routes: Routes,
    reports: Vec<Diagnostic>,
    groups: Vec<DefId>,
    /// The route in the last group, and the one half way.
    last: DefId,
    middle: DefId,
}

/// The first of `each` groups has a path, and the last group has a rest.
fn nest(each: usize) -> Nest {
    let mut draft = support::draft("get \"/a\" { \"\" }\n");
    assert!(draft.sites().is_empty() && draft.earlier.is_empty() && draft.marks.is_empty());
    let builder = &mut draft.builder;
    let (module, span) = {
        let mut all = builder.program().defs().iter();
        let own = all.find(|(_, def)| matches!(def.kind, DefKind::Route(_)));
        let (_, def) = own.expect("there is one");
        (def.parent, def.span)
    };
    let at = |n: usize| Span::new(span.file, TextRange::at(span.start() + n as u32 % 3, 1));
    let literal = |n: usize| Segment::Literal {
        text: format!("s{}", n % 7).into(),
        span: at(n),
    };
    let path = |segments| RoutePath { segments, span };
    let route = |segments| {
        DefKind::Route(RouteDecl {
            verb: Verb::Get,
            path: path(segments),
            params: Vec::new(),
            options: Vec::new(),
            handler: None,
        })
    };
    let mut around: Parent = module;
    let mut groups = Vec::new();
    for _ in 0..DEPTH {
        let group = builder.def(around, None, "g", span, Visibility::Module);
        groups.push(group);
        around = Parent::Def(group);
    }
    // One at the end of the nest, and one half way.
    let last = builder.def(around, None, "r", span, Visibility::Module);
    let half = Parent::Def(groups[DEPTH / 2]);
    let middle = builder.def(half, None, "r", span, Visibility::Module);
    builder.set_kind(last, route(vec![literal(0)]));
    builder.set_kind(middle, route(Vec::new()));
    let hole = Name {
        symbol: builder.name("hole"),
        span: at(1),
    };
    for (n, &group) in groups.iter().enumerate() {
        let next = groups.get(n + 1).copied().unwrap_or(last);
        let mut members = vec![GroupMember::Def(next)];
        members.extend((n == DEPTH / 2).then_some(GroupMember::Def(middle)));
        let segment = match n % each {
            0 => Some(literal(n)),
            _ => (n == DEPTH - 1).then_some(Segment::Rest(hole)),
        };
        let kind = DefKind::Group(GroupDecl {
            path: segment.map(|one| path(vec![one])),
            options: Vec::new(),
            members,
        });
        builder.set_kind(group, kind);
    }
    let program = draft.builder.clone().finish_unchecked();
    let (routes, reports) = on_a_small_stack(&program);
    Nest {
        routes,
        reports,
        groups,
        last,
        middle,
    }
}

#[test]
fn a_deep_nest_of_groups() {
    // So the full path is within the limit.
    const EACH: usize = 20;
    let Nest {
        routes,
        reports,
        groups,
        last,
        middle,
    } = nest(EACH);
    let rules: Vec<&str> = reports.iter().map(Diagnostic::rule).collect();
    assert_eq!(rules, ["R-12.2-1"]);
    let deep = routes.get(last).expect("it is there");
    assert_eq!(deep.groups, groups);
    assert_eq!(deep.path.len(), DEPTH / EACH + 2);
    let middle = routes.get(middle).expect("it is there");
    assert_eq!(middle.groups, groups[..=DEPTH / 2]);
    assert_eq!(middle.path.len(), DEPTH / 2 / EACH + 1);
    // Down the whole nest and into its rest.
    let texts = (0..DEPTH).step_by(EACH);
    let texts: Vec<String> = texts.map(|n| format!("s{}", n % 7)).collect();
    let mut pieces: Vec<Piece<'_>> = texts.iter().map(|text| Piece::Literal(text)).collect();
    let half: Vec<Piece<'_>> = pieces[..=DEPTH / 2 / EACH].to_vec();
    assert_eq!(routes.led(&half).expect("it leads there").route, middle.def);
    assert!(routes.led(&pieces).is_none());
    pieces.extend([Piece::Hole; DEPTH]);
    let led = routes.led(&pieces).expect("it leads there");
    assert_eq!((led.route, led.holes.len()), (last, DEPTH));
}

/// Every group has a path, and the first for which there is no room has the one
/// report.
#[test]
fn a_deep_nest_of_groups_with_paths() {
    let nest = nest(1);
    let rules: Vec<&str> = nest.reports.iter().map(Diagnostic::rule).collect();
    assert_eq!(rules, ["R-1.4-P1"]);
    for route in [nest.last, nest.middle] {
        let route = nest.routes.get(route).expect("it is there");
        assert_eq!(route.path.len(), MAX_SEGMENTS + 1);
        assert_eq!(route.path[MAX_SEGMENTS], routes::Segment::Rest(None));
    }
    assert_eq!(nest.routes.get(nest.last).unwrap().groups, nest.groups);
}

/// Every segment can be a literal or a parameter, and no route fits: each way
/// is tried once and none twice.
#[test]
fn a_path_with_many_ways() {
    const DEPTH: usize = 10;
    let text = lines(1 << DEPTH, |n| {
        let path: String = (0..DEPTH).fold(String::new(), |mut path, at| {
            match n >> at & 1 {
                0 => path.push_str("/a"),
                _ => {
                    let _ = write!(path, "/{{p{at}}}");
                }
            }
            path
        });
        let params = (0..DEPTH).filter(|at| n >> at & 1 == 1);
        let params: Vec<String> = params.map(|at| format!("p{at}: str")).collect();
        format!("get \"{path}/end\" ({}) {{ \"\" }}", params.join(", "))
    });
    let program = whole(&text);
    let (routes, reports) = check(&program);
    assert_eq!(reports.len(), 0);
    let mut path = vec![Piece::Literal("a"); DEPTH];
    path.push(Piece::Literal("other"));
    let start = Instant::now();
    for _ in 0..200 {
        assert!(routes.led(&path).is_none());
    }
    let taken = start.elapsed();
    eprintln!("200 paths through {} nodes: {taken:?}", 2 << DEPTH);
    assert!(taken < Duration::from_secs(10), "{taken:?}");
    path[DEPTH] = Piece::Literal("end");
    let led = routes.led(&path).expect("it leads to the first");
    assert_eq!(led.route, routes.all()[0].def);
    let holes = vec![Piece::Hole; DEPTH].into_iter();
    let path: Vec<Piece<'_>> = holes.chain([Piece::Literal("end")]).collect();
    let led = routes.led(&path).expect("it leads to the last");
    assert_eq!(led.route, routes.all()[(1 << DEPTH) - 1].def);
    let all: Vec<Option<u32>> = (0..DEPTH as u32).map(Some).collect();
    assert_eq!(led.holes, all);
}
