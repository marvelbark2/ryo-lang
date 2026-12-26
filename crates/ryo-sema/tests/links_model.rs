//! Random links against a second reading of the rules (§13.5, §14.9).
//!
//! A program is drawn as a tree of groups and routes and as texts made of
//! characters and holes. The model splits each text by hand, tries every route
//! on it, sorts those that fit, and finds the nearest by comparing with all of
//! them. It knows nothing of the code but its public types.

#![forbid(unsafe_code)]

#[path = "results_support.rs"]
mod support;

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::{Duration, Instant};
use support::world;

/// How many programs are drawn, if there is time for all of them.
const PROGRAMS: usize = 400;
/// How often each kind of outcome comes in all of them, at least.
const LEAST: usize = 40;
/// How long all may take. A machine that is too slow for them has tried fewer,
/// which is no mistake of the code.
const LIMIT: Duration = Duration::from_secs(40);
/// The files below the directory of the assets.
const FILES: &[&str] = &["reef", "A", "a/b", "logo.svg", "a b", "", ".", "%41"];

/// SplitMix64.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }

    /// True this many times in a hundred.
    fn often(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }
}

// ── Routes ─────────────────────────────────────────────────────────────────

const WORDS: &[&str] = &["a", "b", "ab", "reef", "assets", "%41", "logo.svg", "reefs"];

/// A segment of a route: a word, one parameter, or a rest.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Word(&'static str),
    One(String),
    Rest(String),
}

impl Part {
    /// How early it is tried.
    fn rank(&self) -> usize {
        match self {
            Part::Word(_) => 0,
            Part::One(_) => 1,
            Part::Rest(_) => 2,
        }
    }

    fn text(&self) -> String {
        match self {
            Part::Word(word) => (*word).to_owned(),
            Part::One(name) => format!("{{{name}}}"),
            Part::Rest(name) => format!("{{{name}...}}"),
        }
    }
}

#[derive(Debug)]
struct Route {
    verb: &'static str,
    path: Vec<Part>,
    /// The path as its own line writes it.
    own: String,
}

impl Route {
    fn shown(&self) -> String {
        format!("{} `{}`", self.verb, written(&self.path))
    }
}

fn written(path: &[Part]) -> String {
    if path.is_empty() {
        return "/".to_owned();
    }
    path.iter()
        .map(|part| format!("/{}", part.text()))
        .collect()
}

struct Plan {
    text: String,
    routes: Vec<Route>,
    names: usize,
}

impl Plan {
    fn parts(&mut self, dice: &mut Dice, most: usize) -> Vec<Part> {
        let count = dice.below(most + 1);
        let parts = (0..count).map(|_| {
            if dice.often(35) {
                self.names += 1;
                Part::One(format!("p{}", self.names))
            } else {
                Part::Word(dice.pick(WORDS))
            }
        });
        parts.collect()
    }

    /// Writes routes and groups below this path.
    fn members(&mut self, dice: &mut Dice, below: &[Part], depth: usize, most: usize) {
        let count = 1 + dice.below(if depth == 0 { 14 } else { 5 });
        for _ in 0..count {
            if self.routes.len() == most {
                return;
            }
            if depth < 3 && dice.often(25) {
                let own = self.parts(dice, 2);
                let path = [below, own.as_slice()].concat();
                writeln!(
                    self.text,
                    "group \"{}\" with {{ public: true }} {{",
                    written(&own)
                )
                .expect("it has room");
                self.members(dice, &path, depth + 1, most);
                self.text.push_str("}\n");
                continue;
            }
            let mut own = self.parts(dice, 3);
            if dice.often(20) {
                self.names += 1;
                own.push(Part::Rest(format!("r{}", self.names)));
            }
            let path = [below, own.as_slice()].concat();
            let verb = dice.pick(&["get", "get", "post", "put", "patch", "delete", "ws"]);
            let mut params: Vec<String> = Vec::new();
            for part in &path {
                if let Part::One(name) | Part::Rest(name) = part {
                    params.push(format!("{name}: str"));
                }
            }
            if verb == "ws" {
                params.push("conn: Socket<str, str>".to_owned());
            }
            let own = written(&own);
            let host = if dice.often(20) {
                ", host: \"a.test\""
            } else {
                ""
            };
            writeln!(
                self.text,
                "{verb} \"{own}\" ({}) with {{ public: true{host} }} {{ let n = 1 }}",
                params.join(", ")
            )
            .expect("it has room");
            self.routes.push(Route { verb, path, own });
        }
    }
}

// ── Texts ──────────────────────────────────────────────────────────────────

/// What a text is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Atom {
    Char(char),
    Hole,
}

fn atoms(text: &str) -> impl Iterator<Item = Atom> {
    text.chars().map(Atom::Char)
}

/// Draws a text that is near to one of the routes, or anything.
fn path(dice: &mut Dice, routes: &[Route]) -> Vec<Atom> {
    let mut own: Vec<Atom> = Vec::new();
    let odd = [
        "", ".", "..", "x", "A", "Reef", "REEFS", "...", "%41", "é", "{", "a b",
    ];
    if !routes.is_empty() && dice.often(80) {
        let route = &routes[dice.below(routes.len())];
        let mut segments: Vec<Vec<Atom>> = Vec::new();
        for part in &route.path {
            match part {
                Part::Word(word) => segments.push(atoms(word).collect()),
                Part::One(_) => segments.push(if dice.often(50) {
                    vec![Atom::Hole]
                } else {
                    atoms(dice.pick(WORDS)).collect()
                }),
                Part::Rest(_) => {
                    for _ in 0..=dice.below(3) {
                        segments.push(if dice.often(30) {
                            vec![Atom::Hole]
                        } else {
                            atoms(dice.pick(WORDS)).collect()
                        });
                    }
                }
            }
        }
        if dice.often(45) {
            let at = dice.below(segments.len() + 1);
            let made: Vec<Atom> = match dice.below(4) {
                0 => vec![Atom::Hole],
                1 => atoms(dice.pick(WORDS)).collect(),
                _ => atoms(dice.pick(&odd)).collect(),
            };
            match dice.below(3) {
                0 if at < segments.len() => _ = segments.remove(at),
                1 if at < segments.len() => segments[at] = made,
                _ => segments.insert(at, made),
            }
        }
        if dice.often(10)
            && let Some(Atom::Char(one)) = segments.iter_mut().flatten().next()
        {
            *one = one.to_ascii_uppercase();
        }
        for segment in segments {
            own.push(Atom::Char('/'));
            own.extend(segment);
        }
        if own.is_empty() || dice.often(5) {
            own.push(Atom::Char('/'));
        }
    } else if dice.often(40) {
        own.extend(atoms("/assets/"));
        own.extend(atoms(dice.pick(FILES)));
    } else {
        own.push(Atom::Char('/'));
        for _ in 0..dice.below(8) {
            own.push(any(dice));
        }
    }
    if dice.often(8) {
        // Something that does not belong there.
        let at = dice.below(own.len() + 1);
        own.insert(at, any(dice));
    }
    if dice.often(25) {
        own.push(Atom::Char('?'));
        for _ in 0..dice.below(6) {
            own.push(any(dice));
        }
    }
    own
}

fn any(dice: &mut Dice) -> Atom {
    if dice.often(15) {
        return Atom::Hole;
    }
    let all = "///ab.%?#\\&=é{ :";
    let n = dice.below(all.chars().count());
    Atom::Char(all.chars().nth(n).expect("it is one of them"))
}

fn address(dice: &mut Dice) -> Vec<Atom> {
    let starts = [
        "http://", "https://", "https://", "mailto:", "tel:", "HTTP://", "ftp://", "//", "/",
        "https:", "", "mailto", "http:/",
    ];
    let mut own: Vec<Atom> = atoms(dice.pick(&starts)).collect();
    if dice.often(80) {
        own.extend(atoms(dice.pick(&["a.test", "a", "a.test:80", ""])));
    }
    if dice.often(60) {
        own.push(Atom::Char(dice.pick(&['/', '/', '?', '#'])));
    }
    for _ in 0..dice.below(5) {
        own.push(any(dice));
    }
    if dice.often(15) {
        let at = dice.below(own.len() + 1);
        own.insert(at, Atom::Hole);
    }
    own
}

/// Writes a text as a literal of the language.
fn literal(dice: &mut Dice, own: &[Atom]) -> String {
    let has_hole = own.contains(&Atom::Hole);
    if !has_hole && dice.often(15) {
        let text: String = own
            .iter()
            .map(|atom| match atom {
                Atom::Char(one) => *one,
                Atom::Hole => unreachable!("it has none"),
            })
            .collect();
        return format!("'{text}'");
    }
    let mut text = String::from("\"");
    for atom in own {
        match atom {
            Atom::Hole => text.push_str("{x}"),
            Atom::Char('\\') => text.push_str("\\\\"),
            Atom::Char('{') => text.push_str("\\u{7b}"),
            Atom::Char(one) if dice.often(4) => {
                write!(text, "\\u{{{:x}}}", *one as u32).expect("it has room");
            }
            Atom::Char(one) => text.push(*one),
        }
    }
    text.push('"');
    text
}

// ── What is expected ───────────────────────────────────────────────────────

/// A segment of a path.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Text(String),
    Hole,
}

#[derive(Debug, PartialEq, Eq)]
enum Leads {
    /// To the route at this place.
    Route(usize),
    Asset(String),
    Nowhere(Vec<Segment>),
    /// Another pass has something to say about it.
    Unread,
}

fn split(own: &[Atom]) -> Option<Vec<Segment>> {
    let is = |n: usize, one: char| own.get(n) == Some(&Atom::Char(one));
    let is_bad = |atom: &Atom| matches!(atom, Atom::Char('#' | '\\'));
    if !is(0, '/') || is(1, '/') || own.iter().any(is_bad) {
        return None;
    }
    let mut all: Vec<Vec<Atom>> = Vec::new();
    for &atom in own.iter().take_while(|&&atom| atom != Atom::Char('?')) {
        match atom {
            Atom::Char('/') => all.push(Vec::new()),
            atom => all.last_mut().expect("it begins with one").push(atom),
        }
    }
    if all == [Vec::new()] {
        return Some(Vec::new());
    }
    let mut segments = Vec::new();
    for segment in all {
        if segment == [Atom::Hole] {
            segments.push(Segment::Hole);
            continue;
        }
        let mut text = String::new();
        for atom in segment {
            let Atom::Char(one) = atom else { return None };
            text.push(one);
        }
        segments.push(Segment::Text(text));
    }
    Some(segments)
}

/// Whether a part of a route takes a segment.
fn takes(part: &Part, segment: &Segment) -> bool {
    match (part, segment) {
        (Part::Word(word), Segment::Text(text)) => word == text,
        (Part::Word(_), Segment::Hole) => false,
        (_, Segment::Text(text)) => !["", ".", ".."].contains(&text.as_str()),
        (_, Segment::Hole) => true,
    }
}

fn fits(path: &[Part], segments: &[Segment]) -> bool {
    match (path, segments) {
        ([], []) => true,
        ([Part::Rest(_)], [_, ..]) => segments.iter().all(|one| takes(&path[0], one)),
        ([part, path @ ..], [segment, segments @ ..]) => {
            takes(part, segment) && fits(path, segments)
        }
        _ => false,
    }
}

fn leads(own: &[Atom], routes: &[Route], seen: &mut BTreeMap<String, usize>) -> Leads {
    let mut count = |what: &str| *seen.entry(what.to_owned()).or_default() += 1;
    let Some(segments) = split(own) else {
        count("not well formed");
        return Leads::Unread;
    };
    let is = |segment: &Segment, text: &str| *segment == Segment::Text(text.to_owned());
    if segments.iter().any(|one| is(one, ".") || is(one, "..")) {
        count("a path with dots");
        return Leads::Nowhere(segments);
    }
    let mut fit: Vec<usize> = (0..routes.len())
        .filter(|&n| fits(&routes[n].path, &segments))
        .collect();
    if let [first, rest @ ..] = segments.as_slice()
        && is(first, "assets")
        && !rest.is_empty()
        && !rest.contains(&Segment::Hole)
    {
        let names = rest.iter().map(|one| match one {
            Segment::Text(text) => text.as_str(),
            Segment::Hole => unreachable!("there is none"),
        });
        let file = names.collect::<Vec<_>>().join("/");
        if FILES.contains(&file.as_str()) {
            count(if fit.is_empty() {
                "an asset"
            } else {
                "an asset before a route"
            });
            return Leads::Asset(file);
        }
    }
    let ranks = |n: usize| routes[n].path.iter().map(Part::rank).collect::<Vec<_>>();
    // It keeps the order of those that are equal.
    fit.sort_by_key(|&n| ranks(n));
    let Some(&first) = fit.first() else {
        count("nowhere");
        return Leads::Nowhere(segments);
    };
    count("a route");
    if fit.len() > 1 {
        count(match ranks(fit[1]).cmp(&ranks(first)) {
            Ordering::Equal => "one of equal routes",
            _ => "the first of several routes",
        });
    }
    if segments.contains(&Segment::Hole) {
        count(match routes[first].path.last() {
            Some(Part::Rest(_)) => "a hole and a rest",
            _ => "a hole and parameters",
        });
    }
    if own.contains(&Atom::Char('?')) {
        count("a route and a query");
    }
    Leads::Route(first)
}

/// How many characters have to change, in the plainest way.
fn apart(one: &str, other: &str) -> usize {
    let one: Vec<char> = one.chars().take(32).collect();
    let other: Vec<char> = other.chars().take(32).collect();
    let mut all = vec![vec![0; other.len() + 1]; one.len() + 1];
    for n in 0..=one.len() {
        for m in 0..=other.len() {
            all[n][m] = if n == 0 || m == 0 {
                n + m
            } else {
                let change = usize::from(one[n - 1] != other[m - 1]);
                (all[n - 1][m - 1] + change)
                    .min(all[n - 1][m] + 1)
                    .min(all[n][m - 1] + 1)
            };
        }
    }
    all[one.len()][other.len()]
}

/// How far a route is from a path: what is left of the longer one, and how
/// the first segments that differ do; and these two.
fn distance<'a>(
    path: &'a [Part],
    segments: &'a [Segment],
) -> ((usize, usize), Option<&'a Segment>, Option<&'a Part>) {
    // A rest stands for as many as there are, and for one at least.
    let mut long: Vec<&Part> = path.iter().collect();
    if let Some(rest @ Part::Rest(_)) = path.last() {
        while long.len() < segments.len() {
            long.push(rest);
        }
    }
    let mut short: Vec<&Segment> = segments.iter().collect();
    let mut long = long.as_slice();
    let mut short = short.as_mut_slice() as &[&Segment];
    while let ([a, more @ ..], [b, others @ ..]) = (long, short)
        && takes(a, b)
    {
        (long, short) = (more, others);
    }
    while let ([more @ .., a], [others @ .., b]) = (long, short)
        && takes(a, b)
    {
        (long, short) = (more, others);
    }
    let left = long.len().max(short.len());
    let (part, segment) = (long.first().copied(), short.first().copied());
    let differ = match (segment, part) {
        (Some(Segment::Hole), _) => 32,
        (Some(Segment::Text(own)), Some(Part::Word(word))) => apart(own, word),
        (Some(Segment::Text(own)), None) => apart(own, ""),
        (None, Some(Part::Word(word))) => apart("", word),
        (_, Some(_)) => 1,
        (None, None) => 32,
    };
    ((left, differ), segment, part)
}

/// What has to be said of a path that leads nowhere, in parts of the hints.
fn hints(segments: &[Segment], routes: &[Route], looks: bool) -> Vec<String> {
    let mut hints = Vec::new();
    let nearest = (0..routes.len()).min_by_key(|&n| distance(&routes[n].path, segments).0);
    if let Some(n) = nearest.filter(|_| looks) {
        hints.push(format!("the nearest is {}", routes[n].shown()));
    }
    let has = |text: &str| segments.contains(&Segment::Text(text.to_owned()));
    if has(".") || has("..") {
        hints.push("`..` mean nothing".to_owned());
    }
    if segments.last() == Some(&Segment::Text(String::new())) {
        hints.push("a `/` too many at the end".to_owned());
    } else if has("") {
        hints.push("two `/` in a row".to_owned());
    }
    let is_file = |one: &Segment| *one != Segment::Hole;
    if segments.len() > 1
        && segments[0] == Segment::Text("assets".to_owned())
        && segments.iter().all(is_file)
        && segments[1..] != [Segment::Text(String::new())]
    {
        hints.push("among the assets".to_owned());
    }
    if let Some(n) = nearest.filter(|_| looks) {
        match distance(&routes[n].path, segments) {
            (_, Some(Segment::Text(own)), Some(Part::Word(word)))
                if own.to_lowercase() == word.to_lowercase() =>
            {
                hints.push("capitals count".to_owned());
            }
            (_, Some(Segment::Hole), Some(Part::Word(word))) => {
                hints.push(format!("the word `{word}`"));
            }
            _ => {}
        }
    }
    hints
}

/// The code of what is wrong with an address.
fn fault(own: &[Atom]) -> Option<&'static str> {
    let start: String = own
        .iter()
        .map_while(|atom| match atom {
            Atom::Char(one) => Some(*one),
            Atom::Hole => None,
        })
        .collect();
    let scheme = ["http://", "https://", "mailto:", "tel:"];
    let Some(scheme) = scheme.into_iter().find(|scheme| start.starts_with(scheme)) else {
        return Some("RSP0009");
    };
    let rest = &own[scheme.len()..];
    if !scheme.ends_with('/') {
        return rest.is_empty().then_some("RSP0010");
    }
    let is_end = |atom: &Atom| matches!(atom, Atom::Char('/' | '?' | '#'));
    let host: Vec<Atom> = rest
        .iter()
        .copied()
        .take_while(|atom| !is_end(atom))
        .collect();
    if host.contains(&Atom::Hole) {
        return Some("RSP0011");
    }
    host.is_empty().then_some("RSP0010")
}

#[test]
fn random_links_agree_with_the_model() {
    let start = Instant::now();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut done = 0;
    for seed in 0..PROGRAMS as u64 {
        if start.elapsed() > LIMIT {
            break;
        }
        done += 1;
        match std::panic::catch_unwind(|| one(seed)) {
            Ok(one) => {
                for (what, count) in one {
                    *seen.entry(what).or_default() += count;
                }
            }
            Err(why) => {
                eprintln!("the program of the seed {seed} differs");
                std::panic::resume_unwind(why);
            }
        }
    }
    if done < PROGRAMS {
        eprintln!("only {done} programs in {LIMIT:?}");
        return;
    }
    let expected = [
        "a route",
        "nowhere",
        "an asset",
        "an asset before a route",
        "a path with dots",
        "not well formed",
        "the first of several routes",
        "one of equal routes",
        "a hole and a rest",
        "a hole and parameters",
        "a route and a query",
        "nothing said while routes are missing",
        "a report that names no route",
        "a program without routes",
        "RSP0009",
        "RSP0010",
        "RSP0011",
        "an address",
        "capitals count",
        "the word",
        "too many at the end",
        "in a row",
        "among the assets",
    ];
    let count = |what: &&str| seen.get(*what).copied().unwrap_or(0);
    let rare: Vec<_> = expected
        .iter()
        .map(|what| (what, count(what)))
        .filter(|&(what, count)| {
            // One of these is a whole program.
            count
                < if *what == "a program without routes" {
                    5
                } else {
                    LEAST
                }
        })
        .collect();
    assert!(rare.is_empty(), "these hardly occur: {rare:?}\n{seen:#?}");
}

/// Draws a program, runs the pass, and compares.
fn one(seed: u64) -> BTreeMap<String, usize> {
    let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9));
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut plan = Plan {
        text: String::new(),
        routes: Vec::new(),
        names: 0,
    };
    if dice.often(5) {
        *seen
            .entry("a program without routes".to_owned())
            .or_default() += 1;
    } else {
        let most = 1 + dice.below(40);
        while plan.routes.len() < most && dice.often(90) {
            plan.members(&mut dice, &[], 0, most);
        }
    }
    let Plan {
        mut text, routes, ..
    } = plan;
    let count = if dice.often(8) {
        600
    } else {
        5 + dice.below(40)
    };
    let mut paths = Vec::new();
    let mut addresses = Vec::new();
    text.push_str("fn paths(x: str) -> [Path] { [\n");
    for _ in 0..count {
        let own = path(&mut dice, &routes);
        let start = text.len();
        text.push_str(&literal(&mut dice, &own));
        paths.push((own, start, text.len()));
        text.push_str(",\n");
    }
    text.push_str("] }\nfn addresses(x: str) -> [Url] { [\n");
    for _ in 0..12 {
        let own = address(&mut dice);
        let start = text.len();
        text.push_str(&literal(&mut dice, &own));
        addresses.push((own, start, text.len()));
        text.push_str(",\n");
    }
    text.push_str("] }\n");

    let mut world = world(&text);
    let knows_all_routes = !dice.often(15);
    let reports = world.check_with(knows_all_routes, &|file| FILES.contains(&file));
    let mut links = Vec::new();
    let mut said = Vec::new();
    let mut looks = 100;
    for (own, start, end) in &paths {
        match leads(own, &routes, &mut seen) {
            Leads::Route(n) => {
                let route = &routes[n];
                links.push((&text[*start..*end], format!("{} {}", route.verb, route.own)));
            }
            Leads::Asset(file) => links.push((&text[*start..*end], format!("asset {file}"))),
            Leads::Nowhere(segments) if knows_all_routes => {
                let hints = hints(&segments, &routes, looks > 0);
                if looks == 0 {
                    *seen
                        .entry("a report that names no route".to_owned())
                        .or_default() += 1;
                }
                looks -= usize::from(looks > 0);
                said.push((*start, *end, "RSP0008", hints));
            }
            Leads::Nowhere(_) => {
                let what = "nothing said while routes are missing";
                *seen.entry(what.to_owned()).or_default() += 1;
            }
            Leads::Unread => {}
        }
    }
    for (own, start, end) in &addresses {
        let fault = fault(own);
        *seen
            .entry(fault.unwrap_or("an address").to_owned())
            .or_default() += 1;
        if let Some(code) = fault {
            said.push((*start, *end, code, Vec::new()));
        }
    }
    let found = world.links();
    let found: Vec<(&str, String)> = found
        .iter()
        .map(|(link, target)| (link.as_str(), target.clone()))
        .collect();
    assert_eq!(found, links, "{text}");
    let places = |start: u32, end: u32, code: String| (start as usize, end as usize, code);
    let told: Vec<_> = reports
        .iter()
        .map(|one| places(one.span().start(), one.span().end(), one.code().to_string()))
        .collect();
    let expected: Vec<_> = said
        .iter()
        .map(|(start, end, code, _)| (*start, *end, (*code).to_owned()))
        .collect();
    assert_eq!(told, expected, "{text}");
    for (report, (start, end, _, hints)) in reports.iter().zip(&said) {
        for hint in hints {
            let is_there = report.hints().iter().any(|own| own.contains(hint.as_str()));
            assert!(
                is_there,
                "{}: {hint}\n{report:#?}\n{text}",
                &text[*start..*end]
            );
        }
        // And nothing else that the model knows.
        for (word, name) in [
            ("the nearest is", "the nearest is"),
            ("mean nothing", "mean nothing"),
            ("too many at the end", "too many at the end"),
            ("in a row", "in a row"),
            ("among the assets", "among the assets"),
            ("capitals count", "capitals count"),
            ("the word", "the word"),
        ] {
            let is_said = report.hints().iter().any(|own| own.contains(word));
            let is_expected = hints.iter().any(|own| own.contains(word));
            assert_eq!(
                is_said, is_expected,
                "{word}: {report:#?} {hints:?}\n{text}"
            );
            *seen.entry(name.to_owned()).or_default() += usize::from(is_said);
        }
    }
    seen
}
