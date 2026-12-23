//! Paths as somebody would write them who wants to do harm, and paths that are
//! only odd. What the answers are is checked elsewhere; here it is that there
//! always is one, soon, and what no answer may be.

use std::hint::black_box;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use proptest::test_runner::Config;
use ryo_http::api::Method;
use ryo_plan::Plans;
use ryo_plan::common::{Place, Setting, Verb};
use ryo_plan::examples::nursery;
use ryo_plan::route::Segment;
use ryo_web::router::{Found, Table, Target};

/// The most that a request head has by default.
const HEAD: usize = 16 * 1024;

/// The table of `get` routes with these patterns, of which `*` is a parameter
/// and `**` a rest. If a host is given, each route is there once more for it.
fn table(patterns: &[&str], host: Option<&str>) -> Table {
    let nursery = nursery();
    let route = nursery.plans.route(nursery.trees).unwrap();
    let mut plans = Plans::new();
    for host in [None, host]
        .into_iter()
        .take(1 + usize::from(host.is_some()))
    {
        for (n, pattern) in patterns.iter().enumerate() {
            let mut plan = route.clone();
            let segments = pattern.split('/').skip(1).filter(|s| !s.is_empty());
            let segments = segments.zip(0..).map(|(s, n)| match s {
                "*" => Segment::Param(n),
                "**" => Segment::Rest(n),
                _ => Segment::Literal(s.into()),
            });
            plan.verb = Verb::Get;
            plan.endpoint.path = segments.collect();
            plan.endpoint.host = host.map(|h| Setting::Known(h.into()));
            plan.place = Place::new("src/main.ryo", n as u32, 0);
            plans.add(plan);
        }
    }
    Table::build(&plans, |_| None).unwrap()
}

/// A table that finds something for as many paths as there can be.
fn greedy() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| {
        let patterns = ["/", "/*", "/a", "/a/*", "/*/b", "/a/**", "/**", "/*/*/c"];
        table(&patterns, Some("x.test"))
    })
}

fn get<'r>(path: &'r str, query: Option<&'r str>) -> Target<'r> {
    Target {
        method: Method::Get,
        upgrade: false,
        host: "x.test:80",
        path,
        query,
    }
}

/// What has to hold of a `Location`, whatever it was made from. Clients leave
/// out tabs and the ends of lines, so what is safe is so without them.
fn is_safe(location: &str) -> bool {
    let path = location.split('?').next().unwrap();
    path.starts_with('/')
        && !path.starts_with("//")
        && !location.contains(|c: char| c.is_ascii_control())
        && !path.contains('\\')
        && !path.to_ascii_lowercase().contains("%5c")
        && !path.to_ascii_lowercase().contains("%2f")
}

fn has_dots(path: &str) -> bool {
    let path = path.to_ascii_lowercase().replace("%2e", ".");
    path.split('/').any(|s| s == "." || s == "..")
}

fn config() -> Config {
    Config {
        failure_persistence: None,
        ..Config::default()
    }
}

/// A path of visible ASCII, with more of what matters than chance would give.
fn visible() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        3 => "[!-~]{1,3}".prop_filter("the path ends at a `?`", |s| !s.contains('?')),
        3 => Just(String::from("/")),
        2 => select(vec![
            "a", "b", "//", "\\", "%5C", "%5c", "%2F", "%2f", "%255C", "%252F", ".", "..", "%2E",
            "%", "evil.test", "@", ":", "%09", "%0D%0A",
        ]).prop_map(String::from),
    ];
    (vec(piece, 0..12), select(vec!["", "/", "/", "//"]))
        .prop_map(|(pieces, end)| format!("/{}{end}", pieces.concat()))
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn a_location_never_leads_to_another_host(
        path in visible(),
        query in proptest::option::of("[!-~]{0,8}"),
    ) {
        let table = greedy();
        if let Found::Redirect(location) = table.find(&get(&path, query.as_deref())) {
            prop_assert!(is_safe(&location), "{} leads to {}", path, location);
            let query = query.map(|q| format!("?{q}")).unwrap_or_default();
            let shorter = path[..path.len() - 1].to_owned();
            prop_assert_eq!(&location, &(shorter.clone() + &query));
            // Whoever goes there comes to a route, or to nothing if there are
            // dots, but is not sent on.
            match table.find(&get(&shorter, None)) {
                Found::Route(..) => {}
                Found::NotFound => prop_assert!(has_dots(&shorter), "{}", shorter),
                other => prop_assert!(false, "{} leads to {:?}", location, other),
            }
        }
    }

    /// Not only what `ryo-http` lets through.
    #[test]
    fn any_text_has_an_answer(
        path in any::<String>(),
        host in any::<String>(),
        odd in vec(select(vec!["/", "/", "%", "%f", "%C3", "%u0041", "\r", "\r\n", "\t", "\0", "é", "\u{10ffff}", "?", "]", ":", "8"]), 0..12),
        upgrade in any::<bool>(),
    ) {
        let table = greedy();
        let odd = odd.concat();
        for path in [path.as_str(), &odd, &format!("/{path}"), &format!("/{odd}/")] {
            for host in [host.as_str(), &odd] {
                let mut target = get(path, Some(host));
                target.host = host;
                target.upgrade = upgrade;
                match table.find(&target) {
                    Found::Redirect(location) => prop_assert!(is_safe(&location)),
                    Found::Route(_, captures) => {
                        prop_assert!(captures.iter().all(|(_, text)| !text.is_empty()));
                    }
                    _ => {}
                }
            }
            prop_assert_eq!(table.error_page(path), None);
        }
    }
}

/// The time that the fastest of some tries takes.
fn fastest(mut run: impl FnMut()) -> Duration {
    let tries = (0..5).map(|_| {
        let start = Instant::now();
        run();
        start.elapsed()
    });
    tries.min().unwrap()
}

#[test]
fn a_head_full_of_path() {
    let fill = |piece: &str| -> String {
        let count = (HEAD - 1) / piece.len();
        format!("/{}", piece.repeat(count))
    };
    let rest = ["/**", "/a/**", "/a/a/**", "/a/*/a/**", "/*/a/*/**"];
    let table = table(&rest, Some("x.test"));
    // What is asked, whether something is found, and what it says.
    let paths = [
        ("slashes", fill("/"), "NotFound"),
        ("segments", fill("a/"), "Redirect"),
        (
            "segments without the slash",
            fill("/a")[1..].into(),
            "Route",
        ),
        ("one segment", fill("a"), "Route"),
        ("escaped letters", fill("%61"), "Route"),
        ("escaped segments", fill("/%61")[1..].into(), "Route"),
        ("escaped characters", fill("%C3%A9"), "Route"),
        ("escaped slashes", fill("%2F"), "NotFound"),
        ("escaped backslashes", fill("%5C"), "NotFound"),
        ("backslashes", fill("\\"), "NotFound"),
        ("escaped zeros", fill("%00"), "BadRequest"),
        ("escaped carriage returns", fill("%0D"), "BadRequest"),
        ("bytes that are no text", fill("%FF"), "BadRequest"),
        ("escapes that are none", fill("%zz"), "BadRequest"),
        ("percent signs", fill("%"), "BadRequest"),
        ("half characters", fill("%C3"), "BadRequest"),
        ("dots", fill("/..")[1..].into(), "NotFound"),
        ("a fault at the end", fill("a/") + "%", "BadRequest"),
    ];
    for (what, path, expected) in &paths {
        assert!(path.len() > HEAD - 8 && path.len() <= HEAD + 1, "{what}");
        let found = table.find(&get(path, None));
        let text = format!("{found:?}");
        assert!(
            text.starts_with(expected),
            "{what}: {}",
            &text[..text.len().min(40)]
        );
        let texts = |found: &Found<'_, '_>| match found {
            Found::Route(_, captures) => captures.iter().map(|(_, text)| text.len()).sum(),
            _ => 0,
        };
        // Without optimisation it takes three milliseconds at most. Gone over
        // once for each of its segments it would take seconds.
        let time = fastest(|| {
            black_box(texts(&table.find(&get(black_box(path), None))));
            black_box(table.error_page(black_box(path)));
        });
        assert!(time < Duration::from_millis(50), "{what}: {time:?}");
    }
}

/// A search through all of a table looks at no segment again, however long it
/// is.
#[test]
fn long_segments_and_many_nodes() {
    // 1,024 ways to the ninth segment, and none of them goes on.
    let patterns: Vec<String> = (0..1 << 10)
        .map(|way| {
            let parts = (0..10).map(|level| if way >> level & 1 == 0 { "/a" } else { "/*" });
            parts.collect::<String>() + "/end"
        })
        .collect();
    let patterns: Vec<&str> = patterns.iter().map(String::as_str).collect();
    let table = table(&patterns, None);
    let ways = "/a".repeat(10);
    let short = format!("{ways}/x");
    let long = format!("{ways}/{}", "x".repeat(HEAD - ways.len() - 1));
    for path in [&short, &long] {
        assert_eq!(table.find(&get(path, None)), Found::NotFound);
    }
    let time = |path: &str| {
        fastest(|| {
            for _ in 0..10 {
                black_box(table.find(&get(black_box(path), None)));
            }
        })
    };
    let (short, long) = (time(&short), time(&long));
    // 16 KiB more, read once for each search. Read at each of the 1,024 nodes
    // it would be a thousand times as much.
    assert!(
        long < short * 20 + Duration::from_millis(20),
        "{short:?}, {long:?}"
    );
}
