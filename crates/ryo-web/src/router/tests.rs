//! The rules one by one, with their edges. The answers here are worked out
//! from the rules by hand; `tests/router_model.rs` compares many more with a
//! model.
//!
//! A route is written as `get /a/{x}`, with its host in between if it has one.
//! Its number is its place in the list, and so is that of a parameter in its
//! path.

use std::borrow::Cow;
use std::collections::BTreeSet;

use proptest::prelude::*;
use proptest::sample::select;
use proptest::test_runner::Config;
use ryo_codec::text::segment::{SegmentError, decode};
use ryo_http::api::{
    ConnectionInfo, HeadParts, Headers, Method, RequestHead, Scheme, TrustedProxies,
    UpgradeProtocol, Version,
};
use ryo_plan::common::{Place, Setting, Verb};
use ryo_plan::examples::nursery;
use ryo_plan::id::{ErrorPageId, LetId};
use ryo_plan::route::Segment;
use ryo_plan::{Plan, Plans};

use super::names::{hash, mix};
use super::table::visits;
use super::{BuildError, Found, Table, Target};

// ── how routes and answers are written ───────────────────────────────────────

fn segments(path: &str) -> Box<[Segment]> {
    let mut inputs = 0..;
    let path = path.strip_prefix('/').unwrap();
    let parts = path.split('/').filter(|_| !path.is_empty());
    let segments = parts.map(|part| {
        if part.ends_with("...}") {
            Segment::Rest(inputs.next().unwrap())
        } else if part.starts_with('{') {
            Segment::Param(inputs.next().unwrap())
        } else {
            Segment::Literal(part.into())
        }
    });
    segments.collect()
}

fn place(n: usize) -> Place {
    Place::new("src/main.ryo", n as u32, 4)
}

fn plans(routes: &[&str]) -> Plans {
    let nursery = nursery();
    let route = nursery.plans.route(nursery.trees).unwrap();
    let socket = nursery.plans.socket(nursery.live).unwrap();
    let error_page = nursery.plans.error_page(nursery.error_page).unwrap();
    let mut plans = Plans::new();
    for (n, text) in routes.iter().enumerate() {
        let (before, path) = text.split_at(text.find('/').unwrap());
        let mut before = before.split_whitespace();
        let (verb, host) = (before.next().unwrap(), before.next());
        // `let2` is the value of a `let`.
        let host = host.map(|h| match h.strip_prefix("let") {
            Some(n) => Setting::Startup(LetId(n.parse().unwrap())),
            None => Setting::Known(Box::from(h)),
        });
        let verb = match verb {
            "get" => Verb::Get,
            "post" => Verb::Post,
            "put" => Verb::Put,
            "patch" => Verb::Patch,
            "delete" => Verb::Delete,
            "ws" => {
                let mut plan = socket.clone();
                plan.endpoint.path = segments(path);
                plan.endpoint.host = host;
                plan.place = place(n);
                plans.add(plan);
                continue;
            }
            "page" => {
                let mut plan = error_page.clone();
                let path = path.split('/').skip(1).filter(|_| path != "/");
                plan.path = path.map(Box::from).collect();
                plan.place = place(n);
                plans.add(plan);
                continue;
            }
            _ => panic!("{text}"),
        };
        let mut plan = route.clone();
        plan.verb = verb;
        plan.endpoint.path = segments(path);
        plan.endpoint.host = host;
        plan.place = place(n);
        plans.add(plan);
    }
    plans
}

/// The hosts of `let0`, `let1` and so on.
const LETS: [Option<&str>; 4] = [Some("x.test"), Some("X.test:99"), Some(":99"), None];

fn build(plans: &Plans) -> Result<Table, BuildError> {
    Table::build(plans, |id| LETS[id.index()].map(Box::from))
}

fn table(routes: &[&str]) -> Table {
    build(&plans(routes)).unwrap()
}

fn error(routes: &[&str]) -> BuildError {
    build(&plans(routes)).unwrap_err()
}

/// The target of `GET /a?q=1`. An `UPGRADE` before the method offers one.
fn target<'r>(host: &'r str, request: &'r str) -> Target<'r> {
    let (upgrade, request) = match request.strip_prefix("UPGRADE ") {
        Some(request) => (true, request),
        None => (false, request),
    };
    let (method, target) = request.split_once(' ').unwrap();
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    };
    Target {
        method: Method::parse(method),
        upgrade,
        host,
        path,
        query,
    }
}

/// An answer as text: `r3 0=new` is route 3, whose first input is `new`.
fn answer(table: &Table, host: &str, request: &str) -> String {
    text_of(&table.find(&target(host, request)))
}

fn text_of(found: &Found<'_, '_>) -> String {
    let (id, captures) = match found {
        Found::Route(id, captures) => (format!("r{}", id.0), captures),
        Found::Socket(id, captures) => (format!("s{}", id.0), captures),
        Found::Redirect(location) => return format!("308 {location}"),
        Found::Options(allow) => return format!("204 {allow}"),
        Found::BadRequest => return "400".into(),
        Found::NotFound => return "404".into(),
        Found::MethodNotAllowed(allow) => return format!("405 {allow}"),
        Found::UpgradeRequired => return "426".into(),
    };
    let captures = captures.iter().map(|(n, text)| format!(" {n}={text}"));
    id + &captures.collect::<String>()
}

/// Asks for `y.test`, which is a host that no route names unless a test says so.
#[track_caller]
fn check(table: &Table, answers: &[(&str, &str)]) {
    for (request, expected) in answers {
        assert_eq!(answer(table, "y.test", request), *expected, "{request}");
    }
}

// ── the example of the task ──────────────────────────────────────────────────

fn example() -> Table {
    table(&[
        "get /a",
        "post /a",
        "get /a/{x}",
        "delete /a/{x}",
        "get /a/new",
        "get /f/{p...}",
        "ws /live",
        "get x.test /{p...}",
    ])
}

#[test]
fn the_example() {
    let table = example();
    check(
        &table,
        &[
            ("HEAD /a/new", "r4"),
            ("DELETE /a/new", "r3 0=new"),
            ("GET /f/b%20c/d", "r5 0=b c/d"),
            ("GET /a/%2541", "r2 0=%41"),
            ("GET /a/b%2Fc", "404"),
            ("GET /a/%5C", "404"),
            ("GET /a/%FF", "400"),
            ("GET /%zz", "400"),
            ("GET /a%2Fb/%00", "400"),
            ("HEAD /a/?q=1", "308 /a?q=1"),
            ("DELETE /a/", "404"),
            ("OPTIONS /a/", "404"),
            ("GET //", "404"),
            ("GET /f", "404"),
            ("GET /f//b", "404"),
            ("GET /a/%2e%2E", "404"),
            ("PUT /a", "405 GET, HEAD, POST, OPTIONS"),
            ("OPTIONS /a/7", "204 GET, HEAD, DELETE, OPTIONS"),
            ("GET /live", "426"),
            ("POST /live", "426"),
            ("TRACE /live", "426"),
            ("OPTIONS /live", "204 OPTIONS"),
        ],
    );
    assert_eq!(answer(&table, "X.TEST:8080", "GET /a/new"), "r7 0=a/new");
}

// ── reading the path ─────────────────────────────────────────────────────────

#[test]
fn a_segment_as_text() {
    use SegmentError::{BadRequest, NotFound};
    for (raw, text) in [
        ("", Ok("")),
        ("a", Ok("a")),
        ("a+b", Ok("a+b")),
        ("%2B", Ok("+")),
        ("%41%4a%4A", Ok("AJJ")),
        ("%2541", Ok("%41")),
        ("%C3%A9", Ok("é")),
        ("é%C3%A9", Ok("éé")),
        ("%2e%2E", Ok("..")),
        // Not two hexadecimal digits after the `%`.
        ("%", Err(BadRequest)),
        ("a%", Err(BadRequest)),
        ("%4", Err(BadRequest)),
        ("%zz", Err(BadRequest)),
        ("%4g", Err(BadRequest)),
        ("%g4", Err(BadRequest)),
        ("%+4", Err(BadRequest)),
        ("%%41", Err(BadRequest)),
        ("%é", Err(BadRequest)),
        // No UTF-8: a byte that never is, half a character, a surrogate, a
        // form that is too long, half a character next to one that is written.
        ("%FF", Err(BadRequest)),
        ("%C3", Err(BadRequest)),
        ("%A9", Err(BadRequest)),
        ("%ED%A0%80", Err(BadRequest)),
        ("%C0%AF", Err(BadRequest)),
        ("%C3é", Err(BadRequest)),
        // Control characters.
        ("%00", Err(BadRequest)),
        ("a%1Fb", Err(BadRequest)),
        ("%7f", Err(BadRequest)),
        ("%7E%20", Ok("~ ")),
        ("%C2%80", Ok("\u{80}")),
        ("%09%0A", Ok("\t\n")),
        ("%0D%0A", Ok("\r\n")),
        ("%0D", Err(BadRequest)),
        ("%0Da", Err(BadRequest)),
        ("%0D%0D%0A", Err(BadRequest)),
        ("\u{1}", Err(BadRequest)),
        ("\r", Err(BadRequest)),
        // Separators, after everything else.
        ("a%2Fb", Err(NotFound)),
        ("%2f", Err(NotFound)),
        ("%5C", Err(NotFound)),
        ("\\", Err(NotFound)),
        ("/", Err(NotFound)),
        ("%2F%00", Err(BadRequest)),
        ("%00%2F", Err(BadRequest)),
        ("%2F%", Err(BadRequest)),
        ("\\%FF", Err(BadRequest)),
    ] {
        assert_eq!(decode(raw).as_deref(), text.as_ref().copied(), "{raw:?}");
        let is_borrowed = matches!(decode(raw), Ok(Cow::Borrowed(_)));
        assert_eq!(is_borrowed, text.is_ok() && !raw.contains('%'), "{raw:?}");
    }
}

#[test]
fn all_control_characters() {
    for b in 0..=0x7f_u8 {
        let is_control = b < 0x20 && b != b'\t' && b != b'\n' || b == 0x7f;
        let is_refused = decode(&format!("a%{b:02X}b")) == Err(SegmentError::BadRequest);
        assert_eq!(is_refused, is_control, "{b}");
        let raw = String::from(char::from(b));
        if b != b'%' {
            let is_refused = decode(&raw) == Err(SegmentError::BadRequest);
            assert_eq!(is_refused, is_control, "{b}");
        }
    }
}

/// A path without a `%` is decoded only if it has a byte that could be
/// refused. Which bytes those are is said in two places.
#[test]
fn a_character_without_an_escape() {
    let table = table(&["get /{x}"]);
    for b in 0..=0x7f_u8 {
        let c = char::from(b);
        let expected = match c {
            // Two segments, one that is refused, and what is no escape.
            '/' | '\\' => String::from("404"),
            '%' => "400".into(),
            '\t' | '\n' => format!("r0 0=a{c}b"),
            _ if c.is_ascii_control() => "400".into(),
            _ => format!("r0 0=a{c}b"),
        };
        let path = format!("/a{c}b");
        let target = Target {
            path: &path,
            query: None,
            ..target("", "GET /")
        };
        assert_eq!(text_of(&table.find(&target)), expected, "{path:?}");
    }
    check(
        &table,
        &[("GET /a\r\nb", "r0 0=a\r\nb"), ("GET /a\r", "400")],
    );
}

#[test]
fn what_cannot_be_read_goes_first() {
    let table = table(&["get /a", "get /{x}", "post /f/{p...}"]);
    check(
        &table,
        &[
            // Whether a route is there, and whatever the method is.
            ("GET /no/such/%zz", "400"),
            ("PUT /%00", "400"),
            ("OPTIONS /%FF", "400"),
            ("BREW /%", "400"),
            ("OPTIONS /%2F", "404"),
            // On either side of what would be a 404.
            ("GET /%2F/%00", "400"),
            ("GET /%00/%2F", "400"),
            ("GET //%00", "400"),
            ("GET /../%00", "400"),
            ("GET /%00/", "400"),
            ("GET /%/", "400"),
            // No redirect either.
            ("GET /a%2F", "404"),
            ("GET /%5C/", "404"),
            ("GET /x%2F/", "404"),
            ("POST /f/a%2fb", "404"),
            ("POST /f/a/b%5cc/d", "404"),
        ],
    );
}

#[test]
fn a_path_that_begins_with_no_slash() {
    let table = table(&["get /", "get /{p...}", "get /a", "get /*"]);
    check(
        &table,
        &[
            ("OPTIONS *", "404"),
            ("GET *", "404"),
            ("GET a", "404"),
            ("GET ", "404"),
            ("GET %00", "404"),
            ("GET a/", "404"),
        ],
    );
}

#[test]
fn empty_segments_and_dots() {
    let table = table(&[
        "get /",
        "get /a",
        "get /a/{x}",
        "get /f/{p...}",
        "get /b/..",
    ]);
    check(
        &table,
        &[
            ("GET /a//", "404"),
            ("GET ///", "404"),
            ("GET //a", "404"),
            ("GET /a//b", "404"),
            ("GET /.", "404"),
            ("GET /a/.", "404"),
            ("GET /a/..", "404"),
            ("GET /a/%2E", "404"),
            ("GET /a/.%2e", "404"),
            ("GET /./a", "404"),
            ("GET /f/a/../b", "404"),
            ("GET /f/a/./b", "404"),
            // Even where a route has it in its pattern.
            ("GET /b/..", "404"),
            ("OPTIONS /a/..", "404"),
            ("OPTIONS /a//b", "404"),
            ("POST /a/..", "404"),
            // These are names like others.
            ("GET /a/...", "r2 0=..."),
            ("GET /a/.b", "r2 0=.b"),
            ("GET /a/a.", "r2 0=a."),
            ("GET /f/..a/b..", "r3 0=..a/b.."),
        ],
    );
}

// ── matching ─────────────────────────────────────────────────────────────────

#[test]
fn literals_are_compared_with_the_decoded_segment() {
    let table = table(&["get /a%41", "get /é", "get /A", "get /a b", "get /a+b/{x}"]);
    check(
        &table,
        &[
            ("GET /a%2541", "r0"),
            ("GET /a%41", "404"),
            ("GET /aA", "404"),
            ("GET /%C3%A9", "r1"),
            ("GET /é", "r1"),
            // The same letter, made of two characters.
            ("GET /e%CC%81", "404"),
            ("GET /%41", "r2"),
            ("GET /a", "404"),
            ("GET /a%20b", "r3"),
            ("GET /a+b", "404"),
            ("GET /a%2Bb/1", "r4 0=1"),
        ],
    );
}

#[test]
fn the_most_specific_pattern_wins() {
    let table = table(&[
        "get /{p...}",
        "get /{x}/b",
        "get /a/{p...}",
        "get /a/{x}",
        "get /a/{x}/c",
        "get /{y}/b/d",
        "get /a/b/{x}/{y}",
        "get /a/{x}/c/e",
        "get /",
    ]);
    check(
        &table,
        &[
            ("GET /", "r8"),
            ("GET /a", "r0 0=a"),
            ("GET /a/b", "r3 0=b"),
            ("GET /b/b", "r1 0=b"),
            ("GET /a/b/c", "r4 0=b"),
            // The search has to leave `/a/b` and `/a/{x}`.
            ("GET /a/b/x", "r2 0=b/x"),
            ("GET /a/b/d", "r2 0=b/d"),
            ("GET /b/b/d", "r5 0=b"),
            ("GET /b/b/e", "r0 0=b/b/e"),
            // From the left: `b` of r6 goes before the `c` of r7.
            ("GET /a/b/c/e", "r6 0=c 1=e"),
            ("GET /a/x/c/e", "r7 0=x"),
            ("GET /a/x/c/f", "r2 0=x/c/f"),
            ("GET /a/b/c/d/e", "r2 0=b/c/d/e"),
        ],
    );
}

#[test]
fn the_search_goes_back() {
    let table = table(&[
        "get /a/{x}/c",
        "get /{y}/b/d",
        "get /{x}/{y}/{z}/e",
        "post /a/b/c",
    ]);
    check(
        &table,
        &[
            ("GET /a/b/d", "r1 0=a"),
            ("GET /a/b/c", "r0 0=b"),
            ("GET /a/b/c/e", "r2 0=a 1=b 2=c"),
            ("GET /a/b/e", "404"),
            ("POST /a/b/c", "r3"),
            ("POST /a/b/d", "405 GET, HEAD, OPTIONS"),
        ],
    );
}

#[test]
fn a_rest_takes_one_segment_or_more() {
    let table = table(&["get /{p...}", "get /f/g/{p...}"]);
    check(
        &table,
        &[
            ("GET /", "404"),
            ("GET //", "404"),
            ("GET //x", "404"),
            ("GET /x//y", "404"),
            ("GET /x", "r0 0=x"),
            ("GET /x/y/z", "r0 0=x/y/z"),
            ("GET /f/g", "r0 0=f/g"),
            ("GET /f/g/h", "r1 0=h"),
            ("GET /f/g/%C3%A9/i%20j", "r1 0=é/i j"),
            ("OPTIONS /", "404"),
        ],
    );
}

#[test]
fn the_verb_goes_before_the_pattern_and_the_host() {
    let table = table(&[
        "get /a/{x}",
        "post /a/new",
        "delete x.test /a/{x}",
        "get /{p...}",
        "put x.test /a/new",
    ]);
    for (request, expected) in [
        ("GET /a/new", "r0 0=new"),
        ("HEAD /a/new", "r0 0=new"),
        ("POST /a/new", "r1"),
        ("DELETE /a/new", "r2 0=new"),
        ("PUT /a/new", "r4"),
        ("POST /a/b", "405 GET, HEAD, DELETE, OPTIONS"),
    ] {
        assert_eq!(answer(&table, "x.test", request), expected, "{request}");
    }
}

/// Another text with the hash of `name` and its length, a multiple of eight.
/// All of it is the same but for the last 16 bytes.
fn with_the_hash_of(name: &str) -> String {
    // Of those the last eight can make up for any difference in the first: what
    // goes into the last step is the exclusive or of the two.
    let (before, end) = name.split_at(name.len() - 16);
    let number = |text: &str| u64::from_le_bytes(text.as_bytes().try_into().unwrap());
    let blocks = before.as_bytes().chunks(8);
    let before_end = blocks.fold(name.len() as u64, |hash, block| {
        mix(hash, u64::from_le_bytes(block.try_into().unwrap()))
    });
    let step = |first: &str| mix(before_end, number(first));
    let other = (0..).find_map(|n: u32| {
        let first = format!("{n:08}");
        let last = number(&end[8..]) ^ step(&end[..8]) ^ step(&first);
        let last = String::from_utf8(last.to_le_bytes().into()).ok()?;
        let is_plain = last.bytes().all(|b| b.is_ascii_alphanumeric());
        is_plain.then(|| format!("{before}{first}{last}"))
    });
    let other = other.unwrap();
    assert_ne!(other, name);
    let whole = |text: &str| hash(text.as_bytes(), 0, text.len());
    assert_eq!(whole(&other), whole(name));
    other
}

/// A client that knows the hash can make a segment with the hash of a name.
#[test]
fn a_segment_with_the_hash_of_a_name() {
    let other = with_the_hash_of("customer-invoice");
    let table = table(&["get /customer-invoice", "get /{x}"]);
    assert_eq!(answer(&table, "", "GET /customer-invoice"), "r0");
    assert_eq!(
        answer(&table, "", &format!("GET /{other}")),
        format!("r1 0={other}")
    );
}

/// What a segment is compared with at one node says nothing about the name at
/// another one.
#[test]
fn two_names_with_one_hash() {
    let name = "customer-invoice";
    let other = with_the_hash_of(name);
    // Also where the marks have moved.
    for before in ["", &"/p".repeat(1_100)] {
        let first = format!("get {before}/a/{name}/1");
        let second = format!("get {before}/{{x}}/{other}/2");
        let table = table(&[&first, &second]);
        for (path, expected) in [
            (format!("/a/{name}/1"), "r0"),
            (format!("/a/{other}/2"), "r1 0=a"),
            // The search comes to both names, and only one of them is right.
            (format!("/a/{name}/2"), "404"),
            (format!("/a/{other}/1"), "404"),
        ] {
            assert_eq!(answer(&table, "", &format!("GET {before}{path}")), expected);
        }
    }
}

#[test]
fn a_hash_depends_on_the_segment_alone() {
    let text = "/0123456789abcdefghijklmnopqrstuvwxyz-0123456789/";
    let mut hashes = BTreeSet::new();
    let mut count = 0;
    for start in 0..text.len() {
        for end in start..=text.len() {
            let alone = &text.as_bytes()[start..end];
            assert_eq!(
                hash(text.as_bytes(), start, end),
                hash(alone, 0, alone.len())
            );
            // Beyond ten characters no two of these are the same.
            if end - start > 10 {
                hashes.insert(hash(alone, 0, alone.len()));
                count += 1;
            }
        }
    }
    assert_eq!(hashes.len(), count);
}

// ── hosts ────────────────────────────────────────────────────────────────────

#[test]
fn a_route_of_the_host_goes_before_all_others() {
    let table = table(&[
        "get /a/new",
        "get x.test /{p...}",
        "get y.test /a/{x}",
        "post /a/new",
        "get z.test /only",
    ]);
    for (host, request, expected) in [
        ("x.test", "GET /a/new", "r1 0=a/new"),
        ("y.test", "GET /a/new", "r2 0=new"),
        ("w.test", "GET /a/new", "r0"),
        // Nothing of the host matches.
        ("x.test", "POST /a/new", "r3"),
        ("y.test", "GET /a/new/b", "404"),
        ("x.test", "GET /", "404"),
        ("z.test", "GET /only", "r4"),
        ("y.test", "GET /only", "404"),
        // What a path accepts is asked of both.
        ("x.test", "PUT /only", "405 GET, HEAD, OPTIONS"),
        ("x.test", "PUT /a/new", "405 GET, HEAD, POST, OPTIONS"),
        ("x.test", "OPTIONS /a/new", "204 GET, HEAD, POST, OPTIONS"),
        ("w.test", "OPTIONS /only", "404"),
        ("z.test", "GET /only/", "308 /only"),
        ("w.test", "GET /only/", "404"),
    ] {
        assert_eq!(answer(&table, host, request), expected, "{host} {request}");
    }
}

#[test]
fn how_hosts_are_compared() {
    let table = table(&[
        "get X.Test /",
        "get y.test:8080 /",
        "get [::1]:80 /",
        "get *.a.test /",
        "get É.test /",
        "get dot.test. /",
        "get w.test: /",
        "get a-very-long-name.of.a.host.test /",
    ]);
    for (host, expected) in [
        ("x.test", "r0"),
        ("X.TEST", "r0"),
        ("x.test:", "r0"),
        ("x.test:1", "r0"),
        ("x.test:99999999999", "r0"),
        ("x.test:a", "404"),
        ("x.test:80a", "404"),
        ("x.test:80:80", "404"),
        ("x.test.", "404"),
        ("a.x.test", "404"),
        ("x.tes", "404"),
        ("y.test", "r1"),
        ("Y.test:443", "r1"),
        ("[::1]", "r2"),
        ("[::1]:", "r2"),
        ("[::1]:443", "r2"),
        ("[::2]", "404"),
        ("::1", "404"),
        ("[:", "404"),
        ("b.a.test", "404"),
        ("*.A.test", "r3"),
        // Only the letters of ASCII have a lower case here.
        ("É.TEST", "r4"),
        ("é.test", "404"),
        ("dot.test.", "r5"),
        ("dot.test.:80", "r5"),
        ("dot.test", "404"),
        ("w.test:7", "r6"),
        ("A-Very-Long-Name.Of.A.Host.Test:1", "r7"),
        ("a-very-long-name.of.a.host.tesu", "404"),
        ("", "404"),
        (":80", "404"),
    ] {
        assert_eq!(answer(&table, host, "GET /"), expected, "{host}");
    }
}

#[test]
fn a_host_that_is_known_at_startup() {
    let table = table(&["get let0 /a", "post let1 /a", "get /a"]);
    assert_eq!(answer(&table, "x.test", "GET /a"), "r0");
    assert_eq!(answer(&table, "x.test:7", "POST /a"), "r1");
    assert_eq!(answer(&table, "y.test", "GET /a"), "r2");
}

// ── the slash at the end ─────────────────────────────────────────────────────

#[test]
fn redirects() {
    let table = table(&[
        "get /",
        "get /a",
        "get /a/{x}",
        "post /p",
        "ws /live",
        "get /f/{p...}",
        "get x.test /x",
    ]);
    check(
        &table,
        &[
            ("GET /", "r0"),
            ("GET /a/", "308 /a"),
            ("HEAD /a/", "308 /a"),
            ("GET /a/?", "308 /a?"),
            ("GET /a/?q=/&r=%2F/", "308 /a?q=/&r=%2F/"),
            ("GET /a/??", "308 /a??"),
            // Escapes stay as they are.
            ("GET /%61/", "308 /%61"),
            ("GET /a/%c3%A9%2541/", "308 /a/%c3%A9%2541"),
            ("GET /f/a/b/", "308 /f/a/b"),
            // It is one slash that goes, and the rest has to match.
            ("GET /a//", "404"),
            ("GET //a/", "404"),
            ("GET /a/b/c/", "404"),
            ("GET //", "308 /"),
            ("GET //?q", "308 /?q"),
            ("GET ///", "404"),
            // A route of another method is none for the request.
            ("GET /p/", "404"),
            ("POST /p/", "308 /p"),
            ("POST /a/", "404"),
            ("OPTIONS /a/", "404"),
            ("TRACE /a/", "404"),
            // Without an upgrade there is no socket route, with one there is.
            ("GET /live/", "404"),
            ("UPGRADE GET /live/", "308 /live"),
            ("UPGRADE CONNECT /live/", "308 /live"),
            ("UPGRADE GET /a/", "308 /a"),
            ("GET /x/", "404"),
        ],
    );
    assert_eq!(answer(&table, "x.test", "GET /x/"), "308 /x");
}

/// A client takes the dots out of a `Location` before it asks again, so it
/// would come to another path (RFC 3986, 5.2.4).
#[test]
fn no_redirect_for_a_path_with_dots() {
    let table = table(&[
        "get /",
        "get /a",
        "get /a/{x}",
        "get /f/{p...}",
        "ws /s/{x}",
    ]);
    let slashes = |path: &str| [path.to_owned(), format!("{path}/")];
    for path in [
        "/.",
        "/..",
        // Under a parameter.
        "/a/.",
        "/a/..",
        "/a/%2e",
        "/a/%2E%2e",
        "/a/.%2E",
        "/a/%2e.",
        // Under a rest, at each place of it.
        "/f/.",
        "/f/..",
        "/f/%2E",
        "/f/a/..",
        "/f/a/%2e%2e",
        "/f/../a",
        "/f/%2e/a",
        "/f/a/../../admin",
        "/f/a/%2e%2E/b/c",
        // Where names stand.
        "/./a",
        "/a/../a",
    ] {
        for path in slashes(path) {
            for query in ["", "?q=1"] {
                let ask = format!("GET {path}{query}");
                assert_eq!(answer(&table, "x.test", &ask), "404", "{ask}");
            }
        }
    }
    for path in ["/s/..", "/s/%2e%2e/"] {
        for method in ["GET", "CONNECT"] {
            let ask = format!("UPGRADE {method} {path}");
            assert_eq!(answer(&table, "x.test", &ask), "404", "{ask}");
        }
    }
    // More than two dots, or anything beside them, is a text like others.
    check(
        &table,
        &[
            ("GET /a/.../", "308 /a/..."),
            ("GET /a/..a/", "308 /a/..a"),
            ("GET /f/a../.b/", "308 /f/a../.b"),
            ("GET /a/%252e/", "308 /a/%252e"),
            ("GET /a/?../", "308 /a?../"),
            // A segment that has no text is told before.
            ("GET /a/../%/", "400"),
        ],
    );
}

#[test]
fn no_redirect_to_another_host() {
    let table = table(&["get /{p...}", "get /{a}/{b}", "get /{a}"]);
    check(
        &table,
        &[
            ("GET //evil.test/", "404"),
            ("GET //", "404"),
            ("GET ///evil.test/", "404"),
            ("GET /\\evil.test/", "404"),
            ("GET /%5Cevil.test/", "404"),
            ("GET /%2Fevil.test/", "404"),
            ("GET /%2F/", "404"),
            ("GET /evil.test/", "308 /evil.test"),
            // Browsers leave out a tab and the end of a line, so without the
            // escapes these would be `//evil.test`.
            ("GET /\t/evil.test/", "308 /%09/evil.test"),
            ("GET /\n/evil.test/", "308 /%0A/evil.test"),
            ("GET /\r\n/evil.test/", "308 /%0D%0A/evil.test"),
            ("GET /%09/evil.test/", "308 /%09/evil.test"),
            ("GET /a/?\r\nb: \0\x7f/é", "308 /a?%0D%0Ab: %00%7F/é"),
            ("GET /é b/", "308 /é b"),
        ],
    );
}

// ── methods ──────────────────────────────────────────────────────────────────

#[test]
fn what_a_path_accepts() {
    // The order is that of the rule, and not that of the plans.
    let table = table(&[
        "delete /a",
        "patch /{x}",
        "put /a",
        "post /{p...}",
        "get /a",
        "ws /a",
        "post /b",
        "ws /s",
        "post /s/{x}",
        "ws /s/{x}",
    ]);
    check(
        &table,
        &[
            (
                "OPTIONS /a",
                "204 GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS",
            ),
            (
                "TRACE /a",
                "405 GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS",
            ),
            (
                "BREW /a",
                "405 GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS",
            ),
            ("get /a", "405 GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS"),
            ("GET /b", "405 POST, PATCH, OPTIONS"),
            ("DELETE /b/c", "405 POST, OPTIONS"),
            // A route of another verb goes before the 426.
            ("GET /s/1", "405 POST, OPTIONS"),
            ("OPTIONS /", "404"),
            ("TRACE /", "404"),
        ],
    );
    let allow = match table.find(&target("y.test", "OPTIONS /b")) {
        Found::Options(allow) => allow,
        other => panic!("{other:?}"),
    };
    let methods: Vec<&str> = allow.methods().collect();
    assert_eq!(methods, ["POST", "PATCH", "OPTIONS"]);
    assert_eq!(format!("{allow:?}"), "Allow(POST, PATCH, OPTIONS)");
}

#[test]
fn socket_routes() {
    let table = table(&[
        "ws /live",
        "get /live",
        "ws /s",
        "post /s",
        "get /page",
        "ws /w/{x}",
        "ws x.test /live",
        "get x.test /s",
        "ws /{p...}",
    ]);
    check(
        &table,
        &[
            ("GET /live", "r1"),
            ("HEAD /live", "r1"),
            ("UPGRADE GET /live", "s0"),
            ("UPGRADE CONNECT /live", "s0"),
            ("GET /s", "405 POST, OPTIONS"),
            ("POST /s", "r3"),
            ("UPGRADE GET /s", "s2"),
            ("UPGRADE GET /w/%C3%A9", "s5 0=é"),
            // Any socket route goes before one of the method.
            ("UPGRADE GET /page", "s8 0=page"),
            ("GET /page", "r4"),
            ("GET /w/1", "426"),
            ("HEAD /w/1", "426"),
            ("DELETE /w/1", "426"),
            ("CONNECT /w/1", "426"),
            ("BREW /w/1", "426"),
            ("OPTIONS /w/1", "204 OPTIONS"),
            ("OPTIONS /s", "204 POST, OPTIONS"),
        ],
    );
    assert_eq!(answer(&table, "x.test", "UPGRADE GET /live"), "s6");
    // A page of the host does not go before a socket route without one.
    assert_eq!(answer(&table, "x.test", "UPGRADE GET /s"), "s2");
}

#[test]
fn an_upgrade_where_there_is_no_socket_route() {
    let table = table(&["get /page", "post /p"]);
    check(
        &table,
        &[
            ("UPGRADE GET /page", "r0"),
            ("UPGRADE CONNECT /page", "405 GET, HEAD, OPTIONS"),
            ("UPGRADE GET /p", "405 POST, OPTIONS"),
            ("UPGRADE GET /no", "404"),
        ],
    );
}

// ── captures ─────────────────────────────────────────────────────────────────

#[test]
fn captures_have_the_numbers_of_the_inputs() {
    let mut plans = plans(&["get /a/{x}/b/{y}/{p...}"]);
    let mut route = match plans.get(ryo_plan::id::PlanId(0)) {
        Some(Plan::Route(route)) => route.clone(),
        other => panic!("{other:?}"),
    };
    // The third input, the first, and the second, among others.
    route.endpoint.path = [
        Segment::Param(5),
        Segment::Literal("a".into()),
        Segment::Param(0),
        Segment::Rest(3),
    ]
    .into();
    plans.add(route);
    let table = build(&plans).unwrap();
    check(
        &table,
        &[
            ("GET /a/1/b/2/3/4", "r0 0=1 1=2 2=3/4"),
            ("GET /x/a/1/b/2/3/4", "r1 5=x 0=1 3=b/2/3/4"),
        ],
    );
}

#[test]
fn a_text_without_an_escape_is_borrowed() {
    let table = table(&["get /{a}/{b}/x/{p...}"]);
    let path = "/1/%32/x/3/4";
    let request = format!("GET {path}");
    let found = table.find(&target("", &request));
    let Found::Route(_, captures) = found else {
        panic!("{found:?}")
    };
    let texts: Vec<_> = captures.iter().collect();
    assert_eq!(texts, [(0, "1".into()), (1, "2".into()), (2, "3/4".into())]);
    let borrowed = texts.iter().map(|(_, t)| matches!(t, Cow::Borrowed(_)));
    assert_eq!(borrowed.collect::<Vec<_>>(), [true, false, true]);
    assert_eq!(format!("{captures:?}"), r#"{0: "1", 1: "2", 2: "3/4"}"#);

    // They live as long as the path, and not as long as the captures.
    let last = { captures.iter().last() };
    assert_eq!(last, Some((2, "3/4".into())));
    // One escape in a rest is enough.
    check(
        &table,
        &[("GET /1/2/x/3/%34/5%2525", "r0 0=1 1=2 2=3/4/5%25")],
    );
}

// ── building ─────────────────────────────────────────────────────────────────

fn duplicate(first: usize, second: usize) -> BuildError {
    BuildError::Duplicate {
        first: place(first),
        second: place(second),
    }
}

#[test]
fn two_routes_with_one_pattern() {
    // Whatever the parameters are called.
    let routes = ["get /", "get /a/{x}", "post /a/{x}", "get /a/{y}"];
    assert_eq!(error(&routes), duplicate(1, 3));
    assert_eq!(error(&["get /", "get /"]), duplicate(0, 1));
    assert_eq!(error(&["ws /{p...}", "ws /{q...}"]), duplicate(0, 1));
    assert_eq!(
        error(&["get x.test /a", "get X.TEST:80 /a"]),
        duplicate(0, 1)
    );
    assert_eq!(
        error(&["get /a", "get x.test /a", "get let0 /a"]),
        duplicate(1, 2)
    );
    assert_eq!(error(&["get let0 /a", "get let1 /a"]), duplicate(0, 1));
    // None of these are.
    table(&[
        "get /a",
        "ws /a",
        "post /a",
        "get x.test /a",
        "get y.test /a",
    ]);
    table(&[
        "get /{x}",
        "get /{x...}",
        "get /x",
        "get /X",
        "get /{x}/{y}",
    ]);
}

#[test]
fn plans_that_cannot_be_served() {
    assert_eq!(
        error(&["get /a", "get /{p...}/a"]),
        BuildError::RestNotLast(place(1))
    );
    assert_eq!(
        error(&["ws /{p...}/{q...}"]),
        BuildError::RestNotLast(place(0))
    );
    assert_eq!(error(&["get /a//b"]), BuildError::EmptyLiteral(place(0)));
    assert_eq!(error(&["get /a/"]), BuildError::EmptyLiteral(place(0)));
    assert_eq!(error(&["ws //a"]), BuildError::EmptyLiteral(place(0)));
    assert_eq!(
        error(&["page /a", "page /a//b"]),
        BuildError::EmptyLiteral(place(1))
    );
    assert_eq!(error(&["get :80 /"]), BuildError::Host(place(0)));
    assert_eq!(error(&["get /", "ws let2 /"]), BuildError::Host(place(1)));
    assert_eq!(error(&["get let3 /"]), BuildError::Host(place(0)));
    let mut plans = plans(&["get x.test /a"]);
    let Some(Plan::Route(mut route)) = plans.get(ryo_plan::id::PlanId(0)).cloned() else {
        panic!()
    };
    route.endpoint.host = Some(Setting::Known("".into()));
    route.place = place(1);
    plans.add(route);
    assert_eq!(build(&plans).unwrap_err(), BuildError::Host(place(1)));
}

#[test]
fn the_first_plan_that_is_wrong() {
    let routes = [
        "get /a",
        "get /b",
        "get /b",
        "get let3 /c",
        "get /{p...}/a",
        "get /a",
    ];
    assert_eq!(error(&routes), duplicate(1, 2));
    assert_eq!(error(&routes[2..]), BuildError::Host(place(1)));
    assert_eq!(error(&routes[4..]), BuildError::RestNotLast(place(0)));
    // Of one plan the path goes first, from the left.
    assert_eq!(
        error(&["get let3 //{p...}/a"]),
        BuildError::EmptyLiteral(place(0))
    );
    assert_eq!(
        error(&["get let3 /{p...}//a"]),
        BuildError::RestNotLast(place(0))
    );
}

#[test]
fn an_error_as_text() {
    let texts = [
        (
            duplicate(1, 2),
            "src/main.ryo:3:5: this route is already declared at src/main.ryo:2:5",
        ),
        (
            BuildError::RestNotLast(place(0)),
            "src/main.ryo:1:5: a rest parameter is not the end of its path",
        ),
        (
            BuildError::EmptyLiteral(place(0)),
            "src/main.ryo:1:5: a segment of the path is empty",
        ),
        (
            BuildError::Host(place(0)),
            "src/main.ryo:1:5: the host of the route is empty or has no value",
        ),
    ];
    for (error, text) in texts {
        assert_eq!(error.to_string(), text);
    }
}

#[test]
fn no_routes() {
    let table = table(&[]);
    check(
        &table,
        &[
            ("GET /", "404"),
            ("OPTIONS /", "404"),
            ("GET /a/", "404"),
            ("GET /%", "400"),
        ],
    );
    assert_eq!(table.error_page("/"), None);
}

#[test]
fn plans_of_other_kinds_are_passed_over() {
    let nursery = nursery();
    let table = Table::build(&nursery.plans, |_| Some("shop.test".into())).unwrap();
    let target = target("shop.test", "GET /office/beds/7");
    match table.find(&target) {
        Found::Route(id, captures) => {
            assert_eq!(id, nursery.bed_page);
            assert_eq!(captures.iter().collect::<Vec<_>>(), [(0, "7".into())]);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(table.error_page("/office/x"), Some(nursery.error_page));
}

/// One table is shared by all workers.
#[test]
fn a_table_can_be_shared() {
    const fn is_shared<T: Send + Sync + 'static>() {}
    const { is_shared::<Table>() };
}

// ── error pages ──────────────────────────────────────────────────────────────

#[test]
fn the_error_page_of_a_group() {
    let table = table(&[
        "get /office/beds",
        "page /office",
        "page /office/beds",
        "page /shop/é",
        "page /shop",
        "page /office",
    ]);
    for (target, page) in [
        ("/office", Some(1)),
        ("/office/", Some(1)),
        ("/office?x", Some(1)),
        ("/office/beds/7", Some(1)),
        ("/office//x", Some(1)),
        ("/off%69ce/x", Some(1)),
        ("/office/%zz", Some(1)),
        ("/office/%2F", Some(1)),
        ("/office/..", Some(1)),
        ("/officer", None),
        ("/office%2Fbeds", None),
        ("/%zz/office", None),
        ("/office%00/x", None),
        ("/OFFICE", None),
        ("//office", None),
        ("/", None),
        ("", None),
        ("office", None),
        ("*", None),
        ("/?/office", None),
        // The first in the order of the plans, also if it is the longer one.
        ("/shop/%C3%A9/x", Some(3)),
        ("/shop/e", Some(4)),
        ("/shop/%FF", Some(4)),
    ] {
        assert_eq!(table.error_page(target), page.map(ErrorPageId), "{target}");
    }
}

#[test]
fn a_group_without_a_path_has_all() {
    let table = table(&["page /a", "page /", "page /b"]);
    for (target, page) in [
        ("/a", 0),
        ("/b", 1),
        ("/", 1),
        ("", 1),
        ("a", 1),
        ("*", 1),
        ("/%", 1),
        ("?/a", 1),
    ] {
        assert_eq!(
            table.error_page(target),
            Some(ErrorPageId(page)),
            "{target}"
        );
    }
}

// ── a target ─────────────────────────────────────────────────────────────────

#[test]
fn the_target_of_a_head() {
    let peer = "192.0.2.1:9999".parse().unwrap();
    let local = "192.0.2.2:80".parse().unwrap();
    let conn = ConnectionInfo::new(1, peer, local, Scheme::Http);
    let version = Version::Http11;
    let parts = HeadParts::new(
        "GET",
        "/a%20/",
        Some(""),
        version,
        "X.test:80",
        Headers::EMPTY,
    );
    let proxies = TrustedProxies::default();
    let head = RequestHead::new(parts, &conn, &proxies).unwrap();
    let target = Target::of(&head);
    assert_eq!(target.method, Method::Get);
    assert!(!target.upgrade);
    assert_eq!(target.host, "X.test:80");
    assert_eq!(target.path, "/a%20/");
    assert_eq!(target.query, Some(""));

    let parts = parts.with_upgrade(UpgradeProtocol::WebSocket);
    let head = RequestHead::new(parts, &conn, &proxies).unwrap();
    assert!(Target::of(&head).upgrade);
}

// ── the bounds ───────────────────────────────────────────────────────────────

/// Every way through twelve levels with a literal and a parameter at each.
fn twelve_levels(verb: &str) -> Vec<String> {
    let routes = (0..1 << 12).map(|way| {
        let path = (0..12).map(|level| match way >> level & 1 {
            0 => "/a".into(),
            _ => format!("/{{p{level}}}"),
        });
        format!("{verb} {}", path.collect::<String>())
    });
    routes.collect()
}

#[test]
fn a_search_comes_to_each_node_once() {
    let mut routes = twelve_levels("get");
    routes.push("ws /a/a/x".into());
    routes.push("post /a/{x}/a/{y}/z".into());
    let table = table(&routes.iter().map(String::as_str).collect::<Vec<_>>());
    let nodes = table.node_count();
    assert!(nodes > 8_000, "{nodes}");
    let long = format!("/{}", "a/".repeat(8_000) + "a");
    let twelve = "/a".repeat(12);
    visits::take();
    // The few that lead to the `ws` and the `post`, and those beside them.
    let others = 20;
    for (request, most, expected) in [
        // One way down, although there are 4,096.
        (format!("GET {twelve}"), 13, "r0"),
        // Nothing has this length, so all nodes of the kind are looked at, and
        // then those of the other kinds, but not of this one again.
        (format!("GET {twelve}/a"), nodes + others, "404"),
        (format!("GET {long}"), nodes + others, "404"),
        (format!("UPGRADE GET {long}"), nodes + others, "404"),
        (format!("GET {long}/"), nodes, "404"),
        (
            "GET /b/b/b/b/b/b/b/b/b/b/b/b/b".into(),
            nodes + others,
            "404",
        ),
    ] {
        assert_eq!(answer(&table, "y.test", &request), expected);
        let visits = visits::take();
        assert!(visits <= most, "{visits} of {nodes}: {request}");
    }
    // A tree without a route of the kind is passed over: there are five nodes
    // on the way to the `post`, and those beside them.
    assert_eq!(answer(&table, "y.test", "POST /a/a/a/a/a/"), "404");
    let visits = visits::take();
    assert!(visits <= 15, "{visits}");
}

fn config() -> Config {
    Config {
        failure_persistence: None,
        ..Config::default()
    }
}

/// Routes with different patterns in any order, all of whose parameters have
/// the same name.
fn any_routes() -> impl Strategy<Value = Vec<String>> {
    let segment = select(vec!["/a", "/a", "/b", "/c", "/{x}", "/{x}", "/{x}"]);
    let segments = proptest::collection::vec(segment, 0..6);
    let start = select(vec!["get ", "get ", "post ", "ws ", "get x.test ", "page "]);
    let rest = select(vec!["", "", "/{p...}"]);
    let route = (start, segments, rest).prop_map(|(start, segments, rest)| {
        let path = segments.concat() + rest;
        let path = match start {
            "page " => path.replace(['{', '}', '.'], ""),
            _ => path,
        };
        start.to_owned() + if path.is_empty() { "/" } else { &path }
    });
    let routes = proptest::collection::btree_set(route, 0..40);
    routes.prop_map(Vec::from_iter).prop_shuffle()
}

proptest! {
    #![proptest_config(config())]

    /// If there is an order of the nodes in which each step leads forward, no
    /// search comes to one a second time, whatever it is that it looks for.
    #[test]
    fn no_way_through_a_table_comes_back(routes in any_routes()) {
        let table = table(&routes.iter().map(String::as_str).collect::<Vec<_>>());
        let steps = table.steps();
        let mut ways_to = vec![0; table.node_count()];
        let mut from = vec![Vec::new(); table.node_count()];
        for (a, b) in steps {
            ways_to[b as usize] += 1;
            from[a as usize].push(b as usize);
        }
        // Takes away what no step leads to, until nothing is left.
        let mut first: Vec<usize> = (0..ways_to.len()).filter(|n| ways_to[*n] == 0).collect();
        let mut taken = 0;
        while let Some(node) = first.pop() {
            taken += 1;
            for next in &from[node] {
                ways_to[*next] -= 1;
                if ways_to[*next] == 0 {
                    first.push(*next);
                }
            }
        }
        prop_assert_eq!(taken, table.node_count());
    }
}

/// Many nodes with a child under one name, which the segment is or is not: it
/// is compared with the name once, and not at each of them.
#[test]
fn a_long_name_is_compared_once() {
    let name = "customer-invoice".repeat(100);
    let mut routes = twelve_levels("get");
    for route in &mut routes {
        *route = format!("{route}/{name}/end");
    }
    let table = table(&routes.iter().map(String::as_str).collect::<Vec<_>>());
    let twelve = "/a".repeat(12);
    // Of the segments on the way there are a few bytes more.
    visits::take_bytes();
    let request = format!("GET {twelve}/{name}/no");
    assert_eq!(answer(&table, "", &request), "404");
    assert!(visits::take() > 2 * 4_096);
    let bytes = visits::take_bytes();
    assert!(bytes <= name.len() + 100, "{bytes}");
    // One with the hash of the name, and equal to it up to the last block.
    let other = with_the_hash_of(&name);
    let request = format!("GET {twelve}/{other}/no");
    assert_eq!(answer(&table, "", &request), "404");
    let bytes = visits::take_bytes();
    assert!(bytes >= name.len(), "{bytes}");
    assert!(bytes <= name.len() + 100, "{bytes}");
}

/// Names as programs have them, and some that would be bad for a hash that
/// leaves something out.
#[test]
fn a_name_is_found_at_once() {
    // Twice as many just fit into 16,384 slots.
    const COUNT: usize = 8_000;
    let under_one = |n| format!("get /item-{n}");
    let under_many = |n| format!("get /{n}/new");
    let on_a_way = |n: usize| format!("get {}", "/a".repeat(n));
    let hosts = |n| format!("get host-{n}.test /");
    let long = |n| format!("get /{}{n:05}{0}", "x".repeat(40));
    let numbers = |n: usize| {
        let bytes = [n >> 12, n >> 6, n].map(|n| char::from(b'0' + (n & 63) as u8));
        format!("get /{}", String::from_iter(bytes).replace('/', "~"))
    };
    let tables: [(&str, Vec<String>); 6] = [
        ("under one node", (0..COUNT).map(under_one).collect()),
        ("under many", (0..COUNT).map(under_many).collect()),
        ("one way", vec![on_a_way(COUNT)]),
        ("hosts", (0..COUNT).map(hosts).collect()),
        ("long", (0..COUNT).map(long).collect()),
        ("short", (0..COUNT).map(numbers).collect()),
    ];
    for (what, routes) in tables {
        let table = table(&routes.iter().map(String::as_str).collect::<Vec<_>>());
        // In a table that is nearly half full, chance alone makes chains of
        // about 30.
        let look = table.longest_look();
        assert!(look <= 100, "{what}: {look}");
    }
}

#[test]
fn a_pattern_of_a_thousand_segments() {
    // In the second one every other segment is a parameter, so the search goes
    // down the first and all the way back.
    let literals = "/a".repeat(1_000);
    let mixed = "/a/{x}".repeat(499) + "/{x}/b";
    let (first, second) = (format!("get {literals}"), format!("get {mixed}"));
    let table = table(&[&first, &second, "get /{p...}"]);
    assert_eq!(answer(&table, "", &format!("GET {literals}")), "r0");
    visits::take();
    let request = format!("GET {}/b", "/a".repeat(999));
    assert!(answer(&table, "", &request).starts_with("r1 0=a 1=a"));
    assert!(visits::take() <= table.node_count());
    let request = format!("GET {}/c", "/a".repeat(999));
    assert!(answer(&table, "", &request).starts_with("r2 0=a/a/a"));
    let request = format!("HEAD {literals}/?q");
    assert_eq!(answer(&table, "", &request), format!("308 {literals}?q"));
}

/// The same routes and the same requests, once as they are, and then all
/// of them under so many segments that some have no mark, or none has.
#[test]
fn a_search_goes_back_beyond_the_marks() {
    let routes = [
        ("get", "/a/{x}/a/bb"),
        ("get", "/{x}/bb/a"),
        ("get", "/a/bb/{x}/{y}"),
        ("get", "/a/a/a/a"),
        ("get", "/{x}/{y}/{z}/bb"),
        ("get", "/{x}/{y}/bb/{z}"),
        ("get", "/a/a/{p...}"),
        ("get", "/bb/{p...}"),
        ("get", "/a"),
        ("post", "/a/bb/a"),
        ("ws", "/{x}/a/{y}"),
    ];
    let under = |prefix: &str| {
        let routes = routes.map(|(verb, path)| format!("{verb} {prefix}{path}"));
        table(&routes.each_ref().map(String::as_str))
    };
    // All paths of one to four segments, with a slash at the end and without.
    let mut paths = vec![String::new()];
    let mut from = 0;
    for _ in 0..4 {
        let to = paths.len();
        for n in from..to {
            for segment in ["/a", "/bb", "/ccc"] {
                paths.push(format!("{}{segment}", paths[n]));
            }
        }
        from = to;
    }
    paths.extend(paths.clone().iter().skip(1).map(|path| format!("{path}/")));
    let plain = under("");
    for depth in [
        28, 29, 30, 31, 32, 33, 1_021, 1_022, 1_023, 1_024, 1_025, 1_100, 1_534, 1_536,
    ] {
        let prefix = "/p".repeat(depth);
        let deep = under(&prefix);
        for path in paths.iter().skip(1) {
            for method in ["GET", "POST", "UPGRADE GET", "OPTIONS"] {
                let expected = answer(&plain, "", &format!("{method} {path}"));
                let found = answer(&deep, "", &format!("{method} {prefix}{path}"));
                assert_eq!(
                    found.replace(&prefix, ""),
                    expected,
                    "{depth} {method} {path}"
                );
            }
        }
    }
}

/// Where the marks belong to a part of the path only, they move with a search,
/// and not for each node that it comes to: a long segment is not read at each.
#[test]
fn marks_do_not_move_for_each_node() {
    // The ways part where the marks have moved, or right where they have to.
    for depth in [1_100, 1_018] {
        let prefix = "/p".repeat(depth);
        // 256 of the ways: what is after the eighth level is the same in all.
        let ways = twelve_levels("get").into_iter().take(256);
        let below = |route: String| route.replacen("get ", &format!("get {prefix}"), 1);
        let routes: Vec<String> = ways.map(|route| below(route) + "/short").collect();
        let table = table(&routes.iter().map(String::as_str).collect::<Vec<_>>());
        let path = format!("{prefix}{}/{}", "/a".repeat(12), "x".repeat(14_000));
        visits::take();
        visits::take_bytes();
        assert_eq!(answer(&table, "", &format!("GET {path}")), "404");
        let (visits, bytes) = (visits::take(), visits::take_bytes());
        assert!(visits > depth + 512, "{visits}");
        assert!(bytes > 14_000, "{bytes}");
        assert!(bytes <= 2 * path.len(), "{bytes} bytes for {visits} nodes");
    }
}

/// What a mark knows of one segment says nothing about the next one that it is
/// for: here the same mark is for two that are 512 segments apart.
#[test]
fn a_mark_that_moved_knows_nothing() {
    let name = "customer-invoice";
    let other = with_the_hash_of(name);
    let path = |far: &str| {
        let (before, between) = ("/p".repeat(520), "/p".repeat(511));
        format!("{before}/{name}{between}/{far}/end")
    };
    let table = table(&[&format!("get {}", path(name))]);
    assert_eq!(answer(&table, "", &format!("GET {}", path(name))), "r0");
    assert_eq!(answer(&table, "", &format!("GET {}", path(&other))), "404");
}

/// If a search goes far up and down again and again, the marks have to go with
/// it. It comes to at least 256 nodes for each time.
#[test]
fn how_often_the_marks_move() {
    let prefix = "/p".repeat(600);
    let ways = twelve_levels("get").into_iter().take(32);
    let end = "/a".repeat(1_200);
    let below = |route: String| route.replacen("get ", &format!("get {prefix}"), 1);
    let routes: Vec<String> = ways.map(|route| below(route) + &end).collect();
    let table = table(&routes.iter().map(String::as_str).collect::<Vec<_>>());
    let path = format!("{prefix}{}{}/x", "/a".repeat(12), "/a".repeat(1_199));
    visits::take();
    visits::take_bytes();
    visits::take_moves();
    assert_eq!(answer(&table, "", &format!("GET {path}")), "404");
    let (visits, bytes) = (visits::take(), visits::take_bytes());
    assert!(visits > 32 * 1_200, "{visits}");
    // They did move for each of the ways, and each time a part was read twice
    // at most.
    assert!(bytes > 32 * 1_024, "{bytes}");
    let (times, moves) = (1 + visits / 256, visits::take_moves());
    assert!(moves <= times, "{moves} times for {visits} nodes");
    assert!(
        bytes <= times * 2 * path.len(),
        "{bytes} for {visits} nodes"
    );
}

/// A search that goes back in small steps, over more segments than there are
/// marks: they have to reach as far to the left as they do to the right.
#[test]
fn marks_for_a_long_way_back() {
    let depth = 2_400;
    let turns = (0..depth).step_by(16).map(|at| "/a".repeat(at) + "/{x}/b");
    let routes: Vec<String> = turns
        .chain([format!("{}/b", "/a".repeat(depth))])
        .map(|path| format!("get {path}"))
        .collect();
    let table = table(&routes.iter().map(String::as_str).collect::<Vec<_>>());
    let path = "/a".repeat(depth + 1);
    visits::take();
    visits::take_bytes();
    visits::take_moves();
    assert_eq!(answer(&table, "", &format!("GET {path}")), "404");
    let (visits, bytes) = (visits::take(), visits::take_bytes());
    assert!(visits > depth + depth / 16, "{visits}");
    let (times, moves) = (1 + visits / 256, visits::take_moves());
    assert!(moves <= times, "{moves} times for {visits} nodes");
    assert!(
        bytes <= times * 2 * path.len(),
        "{bytes} for {visits} nodes"
    );
}

#[test]
fn patterns_beyond_the_marks_on_the_stack() {
    // About 32 and about 1,024 literals: at the limits, below and above.
    for depth in [31, 32, 33, 34, 1_023, 1_024, 1_025, 1_026, 3_000] {
        let path = "/a".repeat(depth);
        let (first, second) = (format!("get {path}"), format!("get {path}/{{x}}/b"));
        let table = table(&[&first, &second]);
        for (below, expected) in [("", "r0"), ("/%31/b", "r1 0=1"), ("/1/b", "r1 0=1")] {
            let request = format!("GET {path}{below}");
            assert_eq!(answer(&table, "", &request), expected, "{depth} {below}");
        }
        for below in ["/1/a", "/b", "/1/b/c"] {
            let request = format!("GET {path}{below}");
            assert_eq!(answer(&table, "", &request), "404", "{depth} {below}");
        }
        let request = format!("GET {}", "/a".repeat(depth - 1));
        assert_eq!(answer(&table, "", &request), "404", "{depth}");
    }
}
