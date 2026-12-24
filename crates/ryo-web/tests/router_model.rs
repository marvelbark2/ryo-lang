//! The route table against a model that keeps a list and goes through it.
//!
//! The model below was written from §12.2 and §12.13 before the table was. It
//! has its own splitting, its own decoding and its own way to compare hosts,
//! and of `ryo_web::router` it uses what is public, to ask and to read the
//! answer. So a fault in one of the two shows as a difference between them.
//!
//! Each case is a set of routes, faulty ones among them, and some requests
//! that are made from the patterns and then spoilt. The set as it is must be
//! refused for the reason that the model finds first. Then the faulty routes
//! are left out, and each request gets the whole of its answer compared.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::OnceLock;

use proptest::prelude::*;
use proptest::sample::{Index, select};
use proptest::test_runner::{Config, TestRng, TestRunner};
use ryo_http::api::Method;
use ryo_plan::common::{Place, Setting, Verb};
use ryo_plan::examples::nursery;
use ryo_plan::id::{ErrorPageId, LetId, PlanId};
use ryo_plan::route::{ErrorPagePlan, RoutePlan, Segment, SocketPlan};
use ryo_plan::{Plan, Plans};
use ryo_web::router::{BuildError, Captures, Found, Table, Target};

// ── what a case is made of ───────────────────────────────────────────────────

/// A route of any sort.
#[derive(Clone, Debug)]
struct Row {
    /// `None` is `ws`.
    verb: Option<Verb>,
    host: HostOption,
    path: Vec<Part>,
}

#[derive(Clone, Copy, Debug)]
enum HostOption {
    None,
    Known(&'static str),
    /// Known at startup: the place in [`STARTUP`].
    Startup(usize),
}

#[derive(Clone, Copy, Debug)]
enum Part {
    Text(&'static str),
    One(u32),
    Rest(u32),
}

/// What the `let`s for hosts hold when the program has started.
const STARTUP: &[Option<&str>] = &[
    Some("x.test"),
    Some("Y.TEST:443"),
    Some("[::1]"),
    None,
    Some(":80"),
];

/// A request, in terms of the routes that it is asked of.
#[derive(Clone, Debug)]
struct Ask {
    /// Which route's pattern the path is made from.
    from: Index,
    /// What stands at its parameters.
    values: Vec<&'static str>,
    spoils: Vec<Spoil>,
    slash: bool,
    /// Whether it is meant for that route: then its method, its host and
    /// whether it offers an upgrade are what the route wants, and not these.
    fits: bool,
    method: Method,
    upgrade: bool,
    host: &'static str,
    query: Option<&'static str>,
}

#[derive(Clone, Debug)]
enum Spoil {
    /// The character there is escaped, with this case of the digits.
    Escape(Index, bool),
    /// This is put in there.
    Insert(Index, &'static str),
    /// The segment there becomes this one.
    Replace(Index, &'static str),
    /// This segment is added.
    Append(&'static str),
    /// The last segment goes.
    Shorten,
    /// The path is this.
    Whole(&'static str),
}

// ── the model ────────────────────────────────────────────────────────────────

/// An answer as text and numbers, to be compared.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Answer {
    Route(u32, Vec<(u32, String)>),
    Socket(u32, Vec<(u32, String)>),
    Redirect(String),
    Options(String),
    BadRequest,
    NotFound,
    MethodNotAllowed(String),
    UpgradeRequired,
}

/// §12.2(4) of one segment: `None` if it is no text that may stand there.
/// Escapes give bytes, and it is the bytes of the whole that have to be UTF-8.
fn model_decode(raw: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut rest = raw.as_bytes().iter().copied();
    while let Some(b) = rest.next() {
        if b == b'%' {
            let high = char::from(rest.next()?).to_digit(16)?;
            let low = char::from(rest.next()?).to_digit(16)?;
            bytes.push((high * 16 + low) as u8);
        } else {
            bytes.push(b);
        }
    }
    let text = String::from_utf8(bytes).ok()?;
    let chars: Vec<char> = text.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        let passes = match c {
            '\t' | '\n' => true,
            '\r' => chars.get(i + 1) == Some(&'\n'),
            '\0'..='\u{1f}' | '\u{7f}' => false,
            _ => true,
        };
        if !passes {
            return None;
        }
    }
    Some(text)
}

/// A host as it is compared (§12.2(7)).
fn model_host(host: &str) -> String {
    let mut chars: Vec<char> = host.chars().map(|c| c.to_ascii_lowercase()).collect();
    let digits = chars
        .iter()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .count();
    let before = chars.len() - digits;
    // In brackets a colon is no port's, but then a `]` ends the text, which is
    // neither a digit nor a colon.
    if before > 0 && chars[before - 1] == ':' {
        chars.truncate(before - 1);
    }
    chars.into_iter().collect()
}

impl Row {
    /// The text of its host. The outer `None` is one that is not to be had.
    fn host_text(&self) -> Option<Option<String>> {
        let text = match self.host {
            HostOption::None => return Some(None),
            HostOption::Known(text) => text,
            HostOption::Startup(n) => STARTUP[n]?,
        };
        let host = model_host(text);
        (!host.is_empty()).then_some(Some(host))
    }

    /// What is wrong with it alone.
    fn faults(&self, place: &Place) -> Vec<BuildError> {
        let mut faults = Vec::new();
        for (i, part) in self.path.iter().enumerate() {
            match part {
                Part::Text("") => faults.push(BuildError::EmptyLiteral(place.clone())),
                Part::Rest(_) if i + 1 < self.path.len() => {
                    faults.push(BuildError::RestNotLast(place.clone()));
                }
                _ => {}
            }
        }
        if self.host_text().is_none() {
            faults.push(BuildError::Host(place.clone()));
        }
        faults
    }

    /// Whether the two may not stand side by side (§12.2(8)).
    fn is_like(&self, other: &Row) -> bool {
        let same_part = |(a, b): (&Part, &Part)| match (a, b) {
            (Part::Text(a), Part::Text(b)) => a == b,
            (Part::One(_), Part::One(_)) | (Part::Rest(_), Part::Rest(_)) => true,
            _ => false,
        };
        self.verb == other.verb
            && self.host_text() == other.host_text()
            && self.path.len() == other.path.len()
            && self.path.iter().zip(&other.path).all(same_part)
    }

    /// Whether it answers for this host.
    fn serves(&self, host: &str) -> bool {
        match self.host_text() {
            Some(Some(name)) => name == model_host(host),
            _ => true,
        }
    }

    /// §12.2(6). What a rest takes is one segment at least.
    fn matches(&self, path: &[String]) -> bool {
        let has_rest = matches!(self.path.last(), Some(Part::Rest(_)));
        let fits = if has_rest {
            path.len() >= self.path.len()
        } else {
            path.len() == self.path.len()
        };
        fits && self.path.iter().enumerate().all(|(i, part)| match part {
            Part::Text(text) => path[i] == *text,
            Part::One(_) => !path[i].is_empty(),
            Part::Rest(_) => path[i..].iter().all(|s| !s.is_empty()),
        })
    }

    fn captures(&self, path: &[String]) -> Vec<(u32, String)> {
        let parts = self.path.iter().enumerate();
        let captures = parts.filter_map(|(i, part)| match part {
            Part::Text(_) => None,
            Part::One(n) => Some((*n, path[i].clone())),
            Part::Rest(n) => Some((*n, path[i..].join("/"))),
        });
        captures.collect()
    }

    /// §12.2(7): what is less is more specific. Two patterns that match one
    /// path differ first where they differ in kind.
    fn specificity(&self) -> Vec<u8> {
        let kinds = self.path.iter().map(|part| match part {
            Part::Text(_) => 0,
            Part::One(_) => 1,
            Part::Rest(_) => 2,
        });
        kinds.collect()
    }
}

/// The routes that remain when the faulty ones are taken out, one after the
/// other, and the fault that is found first: any of these errors.
fn model_build(rows: &[Row]) -> (Vec<usize>, Vec<BuildError>) {
    let mut kept: Vec<usize> = Vec::new();
    let mut first = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let mut faults = row.faults(&place(i));
        if faults.is_empty()
            && let Some(like) = kept.iter().find(|k| rows[**k].is_like(row))
        {
            faults.push(BuildError::Duplicate {
                first: place(*like),
                second: place(i),
            });
        }
        if faults.is_empty() {
            kept.push(i);
        } else if first.is_empty() {
            first = faults;
        }
    }
    (kept, first)
}

/// The segments of a path that begins with `/`.
fn model_split(path: &str) -> Vec<&str> {
    match path {
        "/" => Vec::new(),
        _ => path.split('/').skip(1).collect(),
    }
}

/// The verb of a request, for the routes it asks for (§12.13(1)).
fn model_verb(method: Method) -> Option<Verb> {
    match method {
        Method::Get | Method::Head => Some(Verb::Get),
        Method::Post => Some(Verb::Post),
        Method::Put => Some(Verb::Put),
        Method::Patch => Some(Verb::Patch),
        Method::Delete => Some(Verb::Delete),
        _ => None,
    }
}

/// The answer, by the rules one after another. The routes come with their ids.
fn model_find(rows: &[(u32, &Row)], ask: &Target<'_>) -> Answer {
    if !ask.path.starts_with('/') {
        return Answer::NotFound;
    }

    // §12.2(4)
    let mut path = Vec::new();
    for raw in model_split(ask.path) {
        match model_decode(raw) {
            Some(text) => path.push(text),
            None => return Answer::BadRequest,
        }
    }
    if path.iter().any(|s| s.contains('/') || s.contains('\\')) {
        return Answer::NotFound;
    }

    // The routes that can answer this request, a sort after the other.
    let mut sorts: Vec<Option<Verb>> = Vec::new();
    if ask.upgrade {
        sorts.push(None);
    }
    if let Some(verb) = model_verb(ask.method) {
        sorts.push(Some(verb));
    }

    // §27 row 15, whatever follows.
    if path.iter().any(|s| s == "." || s == "..") {
        return Answer::NotFound;
    }

    // §12.2(5)
    if ask.path != "/" && ask.path.ends_with('/') {
        let shorter = &ask.path[..ask.path.len() - 1];
        let decoded: Vec<String> = model_split(shorter)
            .into_iter()
            .map(|raw| model_decode(raw).unwrap())
            .collect();
        let is_there = rows.iter().any(|(_, row)| {
            sorts.contains(&row.verb) && row.serves(ask.host) && row.matches(&decoded)
        });
        if is_there {
            let query = ask.query.map(|q| format!("?{q}")).unwrap_or_default();
            // Such a character is only in a path that no server passes on.
            let location = format!("{shorter}{query}").replace('\t', "%09");
            return Answer::Redirect(location);
        }
    }
    if path.iter().any(String::is_empty) {
        return Answer::NotFound;
    }

    // §12.2(7)
    let matching: Vec<(u32, &Row)> = rows
        .iter()
        .copied()
        .filter(|(_, row)| row.serves(ask.host) && row.matches(&path))
        .collect();
    for sort in sorts {
        let mut left: Vec<(u32, &Row)> = matching.clone();
        left.retain(|(_, row)| row.verb == sort);
        if left
            .iter()
            .any(|(_, r)| !matches!(r.host, HostOption::None))
        {
            left.retain(|(_, r)| !matches!(r.host, HostOption::None));
        }
        left.sort_by_key(|(_, row)| row.specificity());
        if let Some((id, row)) = left.first() {
            let captures = row.captures(&path);
            return match row.verb {
                Some(_) => Answer::Route(*id, captures),
                None => Answer::Socket(*id, captures),
            };
        }
    }

    // §12.2(9) and §12.13(2)
    let has = |verb| matching.iter().any(|(_, row)| row.verb == Some(verb));
    let mut allow = Vec::new();
    for (name, there) in [
        ("GET", has(Verb::Get)),
        ("HEAD", has(Verb::Get)),
        ("POST", has(Verb::Post)),
        ("PUT", has(Verb::Put)),
        ("PATCH", has(Verb::Patch)),
        ("DELETE", has(Verb::Delete)),
        ("OPTIONS", true),
    ] {
        if there {
            allow.push(name);
        }
    }
    let allow = allow.join(", ");
    if matching.is_empty() {
        Answer::NotFound
    } else if ask.method == Method::Options {
        Answer::Options(allow)
    } else if matching.iter().any(|(_, row)| row.verb.is_some()) {
        Answer::MethodNotAllowed(allow)
    } else {
        Answer::UpgradeRequired
    }
}

/// The page for a request that no route matches: the first whose path begins
/// that of the target.
fn model_page(pages: &[(u32, Vec<&'static str>)], target: &str) -> Option<ErrorPageId> {
    let path = target.split('?').next().unwrap();
    let begins = |page: &[&str]| {
        if page.is_empty() {
            return true;
        }
        if !path.starts_with('/') {
            return false;
        }
        let segments = model_split(path);
        page.len() <= segments.len()
            && page
                .iter()
                .zip(segments)
                .all(|(name, raw)| model_decode(raw).as_deref() == Some(*name))
    };
    let first = pages.iter().find(|(_, page)| begins(page));
    first.map(|(id, _)| ErrorPageId(*id))
}

// ── the plans of a case ──────────────────────────────────────────────────────

fn place(n: usize) -> Place {
    Place::new("src/routes.ryo", n as u32, 2)
}

/// A route, a socket route, an error page, and a plan of another kind.
fn templates() -> &'static (RoutePlan, SocketPlan, ErrorPagePlan, Plan) {
    static TEMPLATES: OnceLock<(RoutePlan, SocketPlan, ErrorPagePlan, Plan)> = OnceLock::new();
    TEMPLATES.get_or_init(|| {
        let n = nursery();
        (
            n.plans.route(n.echo).unwrap().clone(),
            n.plans.socket(n.live).unwrap().clone(),
            n.plans.error_page(n.error_page).unwrap().clone(),
            n.plans.get(n.sweep).unwrap().clone(),
        )
    })
}

/// Adds the route that was the `n`th of its set.
fn add(plans: &mut Plans, n: usize, row: &Row) -> u32 {
    let (route, socket, ..) = templates();
    let path: Box<[Segment]> = row
        .path
        .iter()
        .map(|part| match part {
            Part::Text(text) => Segment::Literal((*text).into()),
            Part::One(n) => Segment::Param(*n),
            Part::Rest(n) => Segment::Rest(*n),
        })
        .collect();
    let host = match row.host {
        HostOption::None => None,
        HostOption::Known(text) => Some(Setting::Known(text.into())),
        HostOption::Startup(n) => Some(Setting::Startup(LetId(n as u32))),
    };
    let id: PlanId = match row.verb {
        Some(verb) => {
            let mut plan = route.clone();
            plan.verb = verb;
            plan.endpoint.path = path;
            plan.endpoint.host = host;
            plan.place = place(n);
            plans.add(plan).into()
        }
        None => {
            let mut plan = socket.clone();
            plan.endpoint.path = path;
            plan.endpoint.host = host;
            plan.place = place(n);
            plans.add(plan).into()
        }
    };
    id.0
}

fn build(plans: &Plans) -> Result<Table, BuildError> {
    Table::build(plans, |id| STARTUP[id.index()].map(Into::into))
}

/// The answer of the table, in the form of the model's. Where a path has no
/// escape, each text has to be borrowed from it.
fn answer(found: &Found<'_, '_>, path: &str) -> Answer {
    let texts = |captures: &Captures<'_, '_>| {
        let texts = captures.iter().map(|(n, text)| {
            assert!(path.contains('%') || matches!(text, Cow::Borrowed(_)));
            (n, text.into_owned())
        });
        texts.collect::<Vec<_>>()
    };
    match found {
        Found::Route(id, captures) => Answer::Route(id.0, texts(captures)),
        Found::Socket(id, captures) => Answer::Socket(id.0, texts(captures)),
        Found::Redirect(location) => Answer::Redirect(location.clone()),
        Found::Options(allow) => Answer::Options(allow.to_string()),
        Found::BadRequest => Answer::BadRequest,
        Found::NotFound => Answer::NotFound,
        Found::MethodNotAllowed(allow) => Answer::MethodNotAllowed(allow.to_string()),
        Found::UpgradeRequired => Answer::UpgradeRequired,
    }
}

// ── what the cases are drawn from ────────────────────────────────────────────

/// Few, so that patterns overlap. `%41` is a text of three characters.
const NAMES: &[&str] = &["a", "b", "new", "a", "b", "é", "%41", "A"];

fn verbs() -> impl Strategy<Value = Option<Verb>> {
    prop_oneof![
        5 => Just(Some(Verb::Get)),
        2 => Just(Some(Verb::Post)),
        1 => Just(Some(Verb::Put)),
        1 => Just(Some(Verb::Patch)),
        2 => Just(Some(Verb::Delete)),
        3 => Just(None),
    ]
}

fn hosts() -> impl Strategy<Value = HostOption> {
    prop_oneof![
        24 => Just(HostOption::None),
        8 => select(&["x.test", "X.Test:80", "y.test", "y.test:", "*.test"][..])
            .prop_map(HostOption::Known),
        3 => (0..3usize).prop_map(HostOption::Startup),
        1 => prop_oneof![
            Just(HostOption::Startup(3)),
            Just(HostOption::Startup(4)),
            Just(HostOption::Known("")),
            Just(HostOption::Known(":8080")),
        ],
    ]
}

fn rows() -> impl Strategy<Value = Row> {
    let part = prop_oneof![
        60 => select(NAMES).prop_map(Part::Text),
        40 => (0..9u32).prop_map(Part::One),
        1 => Just(Part::Text("")),
        1 => (0..9u32).prop_map(Part::Rest),
    ];
    let path = (
        prop::collection::vec(part, 0..5),
        prop::option::weighted(0.2, 0..9u32),
    );
    (verbs(), hosts(), path).prop_map(|(verb, host, (mut path, rest))| {
        path.extend(rest.map(Part::Rest));
        Row { verb, host, path }
    })
}

/// Values of parameters, as they stand in a path.
const VALUES: &[&str] = &[
    "a", "b", "new", "7", "%41", "%2541", "b%20c", "+", "%C3%A9", "é", "x:y@z",
];

fn spoils() -> impl Strategy<Value = Spoil> {
    let inserted = [
        "%2F", "%2f", "%5C", "\\", "%00", "%0D", "%0A", "%0D%0A", "%09", "%7F", "%C2%80", "%FF",
        "%C3", "%zz", "%4", "%", "/", "//", ".", "%2E", "\t", "\u{1}", "%25",
    ];
    let segments = ["", ".", "..", "%2e", ".%2E", "...", "%", "a%2Fb", "%5c"];
    let wholes = [
        "*", "", "a/b", "/", "//", "///", "//a", "//a/", "/./", "/a/../", "\\a", "/%",
    ];
    prop_oneof![
        8 => (any::<Index>(), any::<bool>()).prop_map(|(i, upper)| Spoil::Escape(i, upper)),
        5 => (any::<Index>(), select(inserted.to_vec())).prop_map(|(i, t)| Spoil::Insert(i, t)),
        3 => (any::<Index>(), select(segments.to_vec())).prop_map(|(i, t)| Spoil::Replace(i, t)),
        2 => select(VALUES).prop_map(Spoil::Append),
        2 => Just(Spoil::Shorten),
        1 => select(wholes.to_vec()).prop_map(Spoil::Whole),
    ]
}

fn asks() -> impl Strategy<Value = Ask> {
    let methods = prop_oneof![
        5 => Just(Method::Get),
        2 => Just(Method::Head),
        3 => Just(Method::Post),
        1 => Just(Method::Put),
        1 => Just(Method::Patch),
        2 => Just(Method::Delete),
        3 => Just(Method::Options),
        1 => Just(Method::Connect),
        1 => Just(Method::Trace),
        1 => Just(Method::Other),
    ];
    let hosts = [
        "x.test",
        "X.TEST:8080",
        "y.test",
        "y.Test:",
        "z.test",
        "x.test.",
        "*.test",
        "a.test",
        "[::1]:80",
        "[::1]",
        "::1",
        "",
    ];
    let queries = [
        None,
        None,
        Some(""),
        Some("q=1"),
        Some("next=//evil.test/%5C"),
    ];
    (
        any::<Index>(),
        prop::collection::vec(select(VALUES), 8),
        prop_oneof![3 => Just(0..1usize), 4 => Just(1..2), 1 => Just(2..5)]
            .prop_flat_map(|n| prop::collection::vec(spoils(), n)),
        (prop::bool::weighted(0.2), prop::bool::weighted(0.4)),
        methods,
        prop::bool::weighted(0.15),
        select(hosts.to_vec()),
        select(queries.to_vec()),
    )
        .prop_map(
            |(from, values, spoils, (slash, fits), method, upgrade, host, query)| Ask {
                from,
                values,
                spoils,
                slash,
                fits,
                method,
                upgrade,
                host,
                query,
            },
        )
}

/// The request, with the path that belongs to it.
fn target_of<'r>(ask: &Ask, rows: &[&Row], path: &'r str) -> Target<'r> {
    let mut target = Target {
        method: ask.method,
        upgrade: ask.upgrade,
        host: ask.host,
        path,
        query: ask.query,
    };
    if ask.fits && !rows.is_empty() {
        let row = ask.from.get(rows);
        target.upgrade = row.verb.is_none();
        target.method = match row.verb {
            // HTTP/1.1 opens a WebSocket with the one, HTTP/2 with the other.
            None if ask.slash => Method::Connect,
            Some(Verb::Get) if ask.slash => Method::Head,
            None | Some(Verb::Get) => Method::Get,
            Some(Verb::Post) => Method::Post,
            Some(Verb::Put) => Method::Put,
            Some(Verb::Patch) => Method::Patch,
            Some(Verb::Delete) => Method::Delete,
        };
        target.host = match row.host {
            HostOption::None => target.host,
            HostOption::Known(host) => host,
            HostOption::Startup(n) => STARTUP[n].unwrap_or_default(),
        };
    }
    target
}

/// The path of a request: the pattern of its route with its values, spoilt.
fn path_of(ask: &Ask, rows: &[&Row]) -> String {
    let parts: &[Part] = match rows.is_empty() {
        true => &[],
        false => &ask.from.get(rows).path,
    };
    let mut segments: Vec<String> = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        match part {
            // A pattern is not decoded, so a `%` in it is one in the text.
            Part::Text(text) => segments.push(text.replace('%', "%25")),
            Part::One(_) => segments.push(ask.values[i].into()),
            Part::Rest(n) => {
                let count = 1 + *n as usize % 3;
                segments.extend(ask.values.iter().take(count).map(|v| String::from(*v)));
            }
        }
    }
    let mut path = format!("/{}", segments.join("/"));
    for spoil in &ask.spoils {
        spoil.spoil(&mut path);
    }
    if ask.slash {
        path.push('/');
    }
    path
}

impl Spoil {
    fn spoil(&self, path: &mut String) {
        match self {
            Spoil::Escape(at, upper) => {
                let ends: Vec<usize> = path.char_indices().map(|(i, _)| i).collect();
                let plain = |i: &usize| path.as_bytes()[*i] != b'/' && path.as_bytes()[*i] != b'%';
                let ends: Vec<usize> = ends.into_iter().filter(plain).collect();
                if ends.is_empty() {
                    return;
                }
                let at = *at.get(&ends);
                let c = path[at..].chars().next().unwrap();
                let bytes = c.to_string().into_bytes();
                let escaped = bytes.iter().map(|b| match upper {
                    true => format!("%{b:02X}"),
                    false => format!("%{b:02x}"),
                });
                path.replace_range(at..at + c.len_utf8(), &escaped.collect::<String>());
            }
            Spoil::Insert(at, text) => {
                let mut ends: Vec<usize> = path.char_indices().map(|(i, _)| i).collect();
                ends.push(path.len());
                path.insert_str(*at.get(&ends), text);
            }
            Spoil::Replace(at, text) => {
                let mut segments: Vec<&str> = path.split('/').collect();
                if segments.len() > 1 {
                    let at = 1 + at.index(segments.len() - 1);
                    segments[at] = text;
                    *path = segments.join("/");
                }
            }
            Spoil::Append(text) => {
                path.push('/');
                path.push_str(text);
            }
            Spoil::Shorten => {
                let end = path.rfind('/').unwrap_or(0);
                path.truncate(end.max(1).min(path.len()));
            }
            Spoil::Whole(text) => *path = (*text).into(),
        }
    }
}

// ── the comparison ───────────────────────────────────────────────────────────

fn config() -> Config {
    Config {
        failure_persistence: None,
        ..Config::default()
    }
}

#[test]
fn the_table_agrees_with_the_model() {
    println!("{:#?}", compare(TestRunner::new(config())));
}

/// The same cases each time, so that no share is a matter of chance.
#[test]
fn the_cases_of_the_model_reach_every_answer() {
    let config = Config {
        cases: 256,
        ..config()
    };
    let rng = TestRng::deterministic_rng(config.rng_algorithm);
    let tally = compare(TestRunner::new_with_rng(config, rng));
    let requests = tally.get("a page").unwrap_or(&0) + tally.get("no page").unwrap_or(&0);
    assert!(requests >= 2_000, "{requests}");
    for (what, share) in [
        ("route", 100),
        ("socket", 25),
        ("redirect", 40),
        ("options", 25),
        ("bad request", 25),
        ("not found", 100),
        ("method not allowed", 40),
        ("upgrade required", 10),
        ("a page", 40),
    ] {
        let n = tally.get(what).copied().unwrap_or(0);
        assert!(
            n * 1000 >= requests * share,
            "only {n} of {requests} requests: {what}"
        );
    }
    for what in [
        "a duplicate",
        "a rest that is not last",
        "an empty literal",
        "no host",
    ] {
        assert!(tally.contains_key(what), "never {what}");
    }
}

/// Compares the two for the cases of `runner`, and counts what came of them.
fn compare(mut runner: TestRunner) -> BTreeMap<&'static str, u64> {
    let page = prop::collection::vec(select(&["a", "b", "a", "é", "%41"][..]), 0..3);
    let input = (
        prop::collection::vec(rows(), 0..=40),
        prop::collection::vec(page, 0..4),
        prop::collection::vec(asks(), 1..=24),
    );
    let tally = std::cell::RefCell::new(BTreeMap::<&'static str, u64>::new());
    let count = |what| *tally.borrow_mut().entry(what).or_default() += 1;

    let result = runner.run(&input, |(rows, pages, asks)| {
        let (kept, first) = model_build(&rows);

        // The set as it is.
        let mut plans = Plans::new();
        for (n, row) in rows.iter().enumerate() {
            add(&mut plans, n, row);
        }
        match build(&plans) {
            Ok(_) => prop_assert!(first.is_empty(), "accepted, but the model has {first:?}"),
            Err(e) => {
                prop_assert!(first.contains(&e), "{e:?}, but the model has {first:?}");
                count(match e {
                    BuildError::Duplicate { .. } => "a duplicate",
                    BuildError::RestNotLast(_) => "a rest that is not last",
                    BuildError::EmptyLiteral(_) => "an empty literal",
                    BuildError::Host(_) => "no host",
                    _ => "another error",
                });
            }
        }

        // Those without a fault, among plans of other kinds.
        let (_, _, error_page, other) = templates();
        let mut plans = Plans::new();
        let mut pages = pages.into_iter();
        let mut there = Vec::new();
        let mut pages_there = Vec::new();
        for n in &kept {
            if n % 5 == 1 {
                plans.add(other.clone());
            }
            if n % 7 == 1
                && let Some(path) = pages.next()
            {
                let mut plan = error_page.clone();
                plan.path = path.iter().map(|s| Box::from(*s)).collect();
                pages_there.push((plans.add(plan).0, path));
            }
            there.push((add(&mut plans, *n, &rows[*n]), &rows[*n]));
        }
        let table = match build(&plans) {
            Ok(table) => table,
            Err(e) => return Err(TestCaseError::fail(format!("{e:?} without a fault"))),
        };
        let alone: Vec<&Row> = there.iter().map(|(_, row)| *row).collect();
        for ask in &asks {
            let path = path_of(ask, &alone);
            let target = target_of(ask, &alone, &path);
            let expected = model_find(&there, &target);
            let found = answer(&table.find(&target), &path);
            prop_assert_eq!(&found, &expected, "{:?}", target);
            count(match found {
                Answer::Route(..) => "route",
                Answer::Socket(..) => "socket",
                Answer::Redirect(_) => "redirect",
                Answer::Options(_) => "options",
                Answer::BadRequest => "bad request",
                Answer::NotFound => "not found",
                Answer::MethodNotAllowed(_) => "method not allowed",
                Answer::UpgradeRequired => "upgrade required",
            });

            let whole = match ask.query {
                Some(query) => format!("{path}?{query}"),
                None => path,
            };
            let page = table.error_page(&whole);
            prop_assert_eq!(page, model_page(&pages_there, &whole), "{}", whole);
            count(match page {
                Some(_) => "a page",
                None => "no page",
            });
        }
        Ok(())
    });
    if let Err(e) = result {
        panic!("{e}");
    }

    tally.into_inner()
}
