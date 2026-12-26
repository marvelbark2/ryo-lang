//! Random headers against a second reading of the rules (§12.1 to §12.4,
//! §12.8, §13.5, §14.9).
//!
//! A program is drawn as a plan, a tree of groups and routes, and written as
//! source text. The model answers from the plan, in the plainest way there is:
//! for each route it walks up the groups, it compares every pair of routes, and
//! to follow a path it tries all of them. It knows nothing of the code but its
//! public types.

#![forbid(unsafe_code)]

#[path = "routes_support.rs"]
mod support;

use ryo_base::Diagnostic;
use ryo_sema::hir::{DefKind, GroupMember, Program, Verb};
use ryo_sema::ty::{DefId, SiteId};
use ryo_sema::web::routes::{
    Led, Piece, Route, RouteOption, Routes, Segment, check, fill_origins, site_type,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

/// What stands before the routes of every program.
const HEAD: &str = "\
let closed = true
let inner = \"inner.example\"
let outer = \"outer.example\"
table Shelf { room: str unique, floor: int }
type Wish { title: str, copies: int }
type Code = str(1..8)
enum Size { small, large }
fn page(wish: str) -> str { wish }
fn near_text(of: str) -> query<Shelf> { Shelf }
fn near_int(of: int) -> query<Shelf> { Shelf }
fn near_size(of: Size) -> query<Shelf> { Shelf }
fn near_row(of: Shelf) -> query<Shelf> { Shelf }
fn near_wish(of: Wish) -> query<Shelf> { Shelf }
fn near_json(of: json) -> query<Shelf> { Shelf }
fn near_link(of: LinkToken) -> query<Shelf> { Shelf }
";

/// How many programs are drawn, if there is time for all of them.
const PROGRAMS: usize = 400;
/// How often each kind of outcome comes in all of them, at least.
const LEAST: usize = 20;
/// How long the random tests may take together. A machine that is too slow for
/// all programs has tried fewer, which is no mistake of the code.
const LIMIT: Duration = Duration::from_secs(50);

// ── Drawing ────────────────────────────────────────────────────────────────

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

/// A segment of the plan. A parameter has its name and a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Word(&'static str),
    One(&'static str, Option<&'static str>),
    Rest(&'static str),
}

/// The type of a parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Code,
    Int,
    Size,
    MaybeText,
    Row,
    MaybeRow,
    Wish,
    MaybeWish,
    Raw,
    Json,
    Socket,
    Link,
    Rows,
}

impl Kind {
    fn text(self) -> &'static str {
        match self {
            Kind::Text => "str",
            Kind::Code => "Code",
            Kind::Int => "int",
            Kind::Size => "Size",
            Kind::MaybeText => "str?",
            Kind::Row => "Shelf",
            Kind::MaybeRow => "Shelf?",
            Kind::Wish => "Wish",
            Kind::MaybeWish => "Wish?",
            Kind::Raw => "stream<bytes>",
            Kind::Json => "json",
            Kind::Socket => "Socket<str, str>",
            Kind::Link => "LinkToken",
            Kind::Rows => "[Shelf]",
        }
    }

    /// The function that makes a query of a parameter like this.
    fn near(self) -> Option<&'static str> {
        Some(match self {
            Kind::Text => "near_text",
            Kind::Int => "near_int",
            Kind::Size => "near_size",
            Kind::Row => "near_row",
            Kind::Wish => "near_wish",
            Kind::Json => "near_json",
            Kind::Link => "near_link",
            _ => return None,
        })
    }
}

/// The value of an option. A text comes with the host that it stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Value {
    Yes,
    No,
    Named(&'static str),
    Host(&'static str, &'static str),
    /// Something that is worked out when the program starts.
    Other(&'static str),
}

impl Value {
    fn text(self) -> &'static str {
        match self {
            Value::Yes => "true",
            Value::No => "false",
            Value::Named(text) | Value::Host(text, _) | Value::Other(text) => text,
        }
    }
}

/// Texts of hosts, and what is left of each. Nothing is left of the last.
const HOSTS: [Value; 9] = [
    Value::Host("\"a.example\"", "a.example"),
    Value::Host("\"A.Example:80\"", "a.example"),
    Value::Host("\"a.example.\"", "a.example."),
    Value::Host("\"[::1]:8080\"", "[::1]"),
    Value::Host("\"[::1]\"", "[::1]"),
    Value::Named("inner"),
    Value::Named("outer"),
    Value::Other("inner + \".org\""),
    Value::Host("\":80\"", ""),
];

const OPTIONS: [(&str, RouteOption); 14] = [
    ("public", RouteOption::Public),
    ("safe", RouteOption::Safe),
    ("transaction", RouteOption::Transaction),
    ("isolation", RouteOption::Isolation),
    ("timeout", RouteOption::Timeout),
    ("max_body", RouteOption::MaxBody),
    ("rate_limit", RouteOption::RateLimit),
    ("idempotent", RouteOption::Idempotent),
    ("cors", RouteOption::Cors),
    ("cache", RouteOption::Cache),
    ("invalid", RouteOption::Invalid),
    ("error_page", RouteOption::ErrorPage),
    ("use", RouteOption::Use),
    ("host", RouteOption::Host),
];

#[derive(Debug)]
struct Said {
    name: &'static str,
    value: Value,
    /// Where the name and the value stand.
    at: (u32, u32),
}

#[derive(Debug)]
struct GroupPlan {
    around: Option<usize>,
    path: Vec<(Part, u32)>,
    options: Vec<Said>,
    guards: usize,
}

#[derive(Debug, Clone, Copy)]
struct ParamPlan {
    name: &'static str,
    kind: Kind,
    at: u32,
    /// The parameter that the query after `in` reads, and where that begins.
    scope: Option<(usize, u32)>,
    has_default: bool,
}

#[derive(Debug)]
struct RoutePlan {
    around: Option<usize>,
    verb: Verb,
    path: Vec<(Part, u32)>,
    /// Where the text of the path stands, with its quotes.
    path_at: (u32, u32),
    params: Vec<ParamPlan>,
    options: Vec<Said>,
}

/// A program: its text, and the groups and routes in the order of the text.
#[derive(Debug)]
struct Plan {
    text: String,
    groups: Vec<GroupPlan>,
    routes: Vec<RoutePlan>,
}

struct Draw<'d> {
    dice: &'d mut Dice,
    plan: Plan,
    most: usize,
}

impl Draw<'_> {
    fn at(&self) -> u32 {
        self.plan.text.len() as u32
    }

    /// Writes a path, and says where each part begins.
    fn path(&mut self, parts: &[Part]) -> Vec<(Part, u32)> {
        self.plan.text.push('"');
        if parts.is_empty() {
            self.plan.text.push('/');
        }
        let mut path = Vec::new();
        for &part in parts {
            self.plan.text.push('/');
            let brace = u32::from(!matches!(part, Part::Word(_)));
            path.push((part, self.at() + brace));
            let _ = match part {
                Part::Word(word) => write!(self.plan.text, "{word}"),
                Part::One(name, None) => write!(self.plan.text, "{{{name}}}"),
                Part::One(name, Some(field)) => write!(self.plan.text, "{{{name}.{field}}}"),
                Part::Rest(name) => write!(self.plan.text, "{{{name}...}}"),
            };
        }
        self.plan.text.push('"');
        path
    }

    /// The options of a route with this verb, or of a group.
    fn options(&mut self, verb: Option<Verb>, percent: usize) -> Vec<Said> {
        let is_group = verb.is_none();
        let mut options: Vec<Said> = Vec::new();
        while options.len() < 6 && self.dice.often(percent) {
            let name = if self.dice.often(3) {
                "cached"
            } else {
                // Those that a group hands on and routes replace come often.
                let common = [0, 2, 9, 12, 13];
                let n = match self.dice.often(60) {
                    // Only here does `safe` mean something.
                    true if verb == Some(Verb::Get) && self.dice.often(25) => 1,
                    true => self.dice.pick(&common),
                    false => self.dice.below(OPTIONS.len()),
                };
                OPTIONS[n].0
            };
            let is_single = matches!(name, "safe" | "idempotent" | "invalid");
            if options.iter().any(|one| one.name == name)
                || is_group && is_single && self.dice.often(80)
            {
                continue;
            }
            let value = match name {
                "public" | "safe" | "transaction" | "idempotent" => match self.dice.below(12) {
                    0 => Value::Named("closed"),
                    1..=6 => Value::No,
                    _ => Value::Yes,
                },
                "host" => match self.dice.often(6) {
                    true => HOSTS[HOSTS.len() - 1],
                    false => self.dice.pick(&HOSTS[..HOSTS.len() - 1]),
                },
                "timeout" => Value::Other("5s"),
                "max_body" => Value::Other("700"),
                "invalid" | "error_page" => Value::Other("page"),
                _ => Value::Other("[]"),
            };
            let before = if options.is_empty() { " with { " } else { ", " };
            self.plan.text.push_str(before);
            let name_at = self.at();
            let _ = write!(self.plan.text, "{name}: ");
            let at = (name_at, self.at());
            self.plan.text.push_str(value.text());
            options.push(Said { name, value, at });
        }
        if !options.is_empty() {
            self.plan.text.push_str(" }");
        }
        options
    }

    fn members(&mut self, around: Option<usize>, depth: usize) {
        let count = 1 + self.dice.below(if depth == 0 { 14 } else { 6 });
        for _ in 0..count {
            if self.plan.routes.len() >= self.most {
                return;
            }
            if depth < 4 && self.dice.often(35) {
                self.group(around, depth);
            } else {
                self.route(around);
            }
            if let (Some(around), true) = (around, self.dice.often(20)) {
                self.plan.text.push_str("require closed\n");
                self.plan.groups[around].guards += 1;
            }
        }
    }

    fn group(&mut self, around: Option<usize>, depth: usize) {
        self.plan.text.push_str("group ");
        let mut parts = Vec::new();
        while self.dice.often(45) {
            parts.push(match self.dice.below(25) {
                0 => Part::One("x", None),
                1 => Part::Rest("x"),
                2 | 3 => Part::Word("assets"),
                n => Part::Word(["a", "b"][n % 2]),
            });
        }
        let path = match parts.is_empty() && self.dice.often(50) {
            true => Vec::new(),
            false => self.path(&parts),
        };
        let options = self.options(None, 45);
        let own = self.plan.groups.len();
        self.plan.groups.push(GroupPlan {
            around,
            path,
            options,
            guards: 0,
        });
        self.plan.text.push_str(" {\n");
        self.members(Some(own), depth + 1);
        self.plan.text.push_str("}\n");
    }

    fn route(&mut self, around: Option<usize>) {
        let (word, verb) = self.dice.pick(&[
            ("get", Verb::Get),
            ("get", Verb::Get),
            ("get", Verb::Get),
            ("post", Verb::Post),
            ("post", Verb::Post),
            ("put", Verb::Put),
            ("patch", Verb::Patch),
            ("delete", Verb::Delete),
            ("ws", Verb::Ws),
        ]);
        let _ = write!(self.plan.text, "{word} ");
        let mut parts = Vec::new();
        while parts.len() < 5 && self.dice.often(60) {
            let name = self.dice.pick(&["x", "y", "z"]);
            parts.push(match self.dice.below(20) {
                0..=8 => Part::Word(["a", "b", "c"][self.dice.below(3)]),
                9 => Part::Word("assets"),
                10..=16 => Part::One(name, None),
                17 => Part::One(name, Some(["room", "floor"][self.dice.below(2)])),
                _ => Part::Rest(name),
            });
        }
        let start = self.at();
        let path = self.path(&parts);
        let path_at = (start, self.at());
        self.plan.text.push_str(" (");
        let mut params: Vec<ParamPlan> = Vec::new();
        for name in ["x", "y", "z", "u", "v", "w"] {
            let part = parts
                .iter()
                .find(|part| matches!(part, Part::One(own, _) | Part::Rest(own) if *own == name));
            let is_wanted = match part {
                Some(_) => self.dice.often(95),
                None => self.dice.often(12) || verb == Verb::Ws && name == "u",
            };
            if !is_wanted {
                continue;
            }
            let usual = match part {
                Some(Part::One(_, Some(_))) => Some(Kind::Row),
                Some(Part::One(_, None)) => Some(self.dice.pick(&[
                    Kind::Text,
                    Kind::Code,
                    Kind::Int,
                    Kind::Row,
                    Kind::Size,
                ])),
                Some(_) => Some(self.dice.pick(&[Kind::Text, Kind::Code])),
                None if verb == Verb::Ws && name == "u" => Some(Kind::Socket),
                None => None,
            };
            let kind = usual.filter(|_| self.dice.often(93)).unwrap_or_else(|| {
                self.dice.pick(&[
                    Kind::Text,
                    Kind::Int,
                    Kind::MaybeText,
                    Kind::Row,
                    Kind::MaybeRow,
                    Kind::Wish,
                    Kind::Wish,
                    Kind::MaybeWish,
                    Kind::Raw,
                    Kind::Raw,
                    Kind::Json,
                    Kind::Json,
                    Kind::Socket,
                    Kind::Link,
                    Kind::Rows,
                ])
            });
            if !params.is_empty() {
                self.plan.text.push_str(", ");
            }
            let mut param = ParamPlan {
                name,
                kind,
                at: self.at(),
                scope: None,
                has_default: false,
            };
            let _ = write!(self.plan.text, "{name}: {}", kind.text());
            let is_row = matches!(kind, Kind::Row | Kind::MaybeRow);
            if !params.is_empty() && self.dice.often(if is_row { 60 } else { 2 }) {
                let of = self.dice.below(params.len());
                if let Some(near) = params[of].kind.near() {
                    self.plan.text.push_str(" in ");
                    param.scope = Some((of, self.at()));
                    let _ = write!(self.plan.text, "{near}({})", params[of].name);
                }
            }
            if self.dice.often(6) {
                param.has_default = true;
                self.plan.text.push_str(" = null");
            }
            params.push(param);
        }
        self.plan.text.push(')');
        let options = self.options(Some(verb), 35);
        self.plan.text.push_str(" { \"\" }\n");
        self.plan.routes.push(RoutePlan {
            around,
            verb,
            path,
            path_at,
            params,
            options,
        });
    }
}

fn plan(dice: &mut Dice) -> Plan {
    let most = 1 + dice.below(60);
    let mut draw = Draw {
        dice,
        plan: Plan {
            text: HEAD.to_owned(),
            groups: Vec::new(),
            routes: Vec::new(),
        },
        most,
    };
    while draw.plan.routes.len() < most {
        draw.members(None, 0);
    }
    draw.plan
}

// ── The model ──────────────────────────────────────────────────────────────

/// A report: the place in the text, and the rule.
type Mistake = (u32, &'static str);

/// Who says an option: a group or the route itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    Group(usize),
    Route,
}

/// What is known of a route once the groups around it are looked at.
#[derive(Debug)]
struct Whole {
    path: Vec<Segment>,
    groups: Vec<usize>,
    guards: Vec<(usize, usize)>,
    options: Vec<(RouteOption, By, usize)>,
    is_public: bool,
    is_safe: bool,
    has_transaction: bool,
    is_idempotent: bool,
    host: Host,
}

/// What two routes are compared by, beside the verb and the path.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Host {
    Any,
    Text(&'static str),
    Named(&'static str),
    /// One that only its own place knows.
    At(By, usize, usize),
}

impl Plan {
    /// The groups around a route, the innermost first.
    fn around(&self, route: &RoutePlan) -> Vec<usize> {
        let mut found = Vec::new();
        let mut next = route.around;
        while let Some(group) = next {
            found.push(group);
            next = self.groups[group].around;
        }
        found
    }

    fn is_safe(route: &RoutePlan) -> bool {
        let says_no = |one: &Said| one.name == "safe" && one.value == Value::No;
        route.verb == Verb::Get && !route.options.iter().any(says_no)
    }

    fn is_unsafe(route: &RoutePlan) -> bool {
        route.verb != Verb::Ws && !Plan::is_safe(route)
    }

    /// Whether it says something of its safety that nobody can read, which is
    /// one mistake however much depends on it.
    fn is_open(route: &RoutePlan) -> bool {
        let is_late =
            |one: &Said| one.name == "safe" && !matches!(one.value, Value::Yes | Value::No);
        route.verb == Verb::Get && route.options.iter().any(is_late)
    }

    fn can_write(route: &RoutePlan) -> bool {
        Plan::is_unsafe(route) || Plan::is_open(route)
    }

    fn has_record(route: &RoutePlan) -> bool {
        Plan::records(route).next().is_some()
    }

    /// Whether a parameter is a record, though the path may name it.
    fn names_record(route: &RoutePlan) -> bool {
        let mut all = route.params.iter();
        all.any(|param| matches!(param.kind, Kind::Wish | Kind::MaybeWish))
    }

    /// The places of the parameters that are records of the request.
    fn records(route: &RoutePlan) -> impl Iterator<Item = usize> + '_ {
        Plan::free(route, |kind| matches!(kind, Kind::Wish | Kind::MaybeWish))
    }

    /// The places of the parameters of a kind that the path does not name.
    fn free(route: &RoutePlan, is_it: fn(Kind) -> bool) -> impl Iterator<Item = usize> + '_ {
        let all = route.params.iter().enumerate();
        all.filter(move |(_, param)| is_it(param.kind) && Plan::part(route, param.name).is_none())
            .map(|(n, _)| n)
    }

    /// The first part of a path that names a parameter.
    fn part(route: &RoutePlan, name: &str) -> Option<Part> {
        let names =
            |part: &Part| matches!(part, Part::One(own, _) | Part::Rest(own) if *own == name);
        route.path.iter().map(|one| one.0).find(names)
    }

    /// What §12.8 has against an option where it stands, and then against what
    /// it says.
    fn wrong(said: &Said, route: Option<&RoutePlan>) -> Option<Mistake> {
        let is_route = |holds: fn(&RoutePlan) -> bool| route.is_some_and(holds);
        let is_group = route.is_none();
        let (name, value) = said.at;
        let place = match said.name {
            "safe" => (is_route(|route| route.verb == Verb::Get), "R-12.8-T1-2"),
            "transaction" => (is_group || is_route(Plan::can_write), "R-12.8-T1-3"),
            "isolation" => (is_group || is_route(Plan::can_write), "R-12.8-T1-4"),
            "idempotent" => (is_route(Plan::can_write), "R-12.8-T1-8"),
            "cache" => (
                is_group || is_route(|route| route.verb == Verb::Get),
                "R-12.8-T1-10",
            ),
            "invalid" => (is_route(Plan::names_record), "R-12.8-T1-11"),
            "cached" => (false, "R-12.8-P1"),
            _ => (true, ""),
        };
        if !place.0 {
            return Some((name, place.1));
        }
        let is_word = matches!(said.value, Value::Yes | Value::No);
        let rule = match said.name {
            "public" if !is_word => "R-12.8-T1-1",
            "safe" if !is_word => "R-12.8-T1-2",
            "transaction" if !is_word => "R-12.8-T1-3",
            "idempotent" if !is_word => "R-12.8-T1-8",
            "host" if matches!(said.value, Value::Host(_, "")) => "R-12.8-T1-14",
            _ => return None,
        };
        Some((value, rule))
    }

    /// Whether a route has an option that it says itself, be it a mistake or
    /// one that another mistake hides.
    fn can_have(route: &RoutePlan, name: &str) -> bool {
        match name {
            "transaction" | "isolation" | "idempotent" => Plan::is_unsafe(route),
            "invalid" => Plan::has_record(route),
            _ => true,
        }
    }

    /// Whether what a group says of an option is meant for a route.
    fn is_meant(route: &RoutePlan, name: &str) -> bool {
        match name {
            "safe" | "idempotent" | "invalid" => false,
            "transaction" | "isolation" => Plan::is_unsafe(route),
            "cache" => route.verb == Verb::Get,
            "error_page" => route.verb != Verb::Ws,
            _ => true,
        }
    }

    fn whole(&self, route: &RoutePlan) -> Whole {
        let mut inner_first = self.around(route);
        let number = |name: &str| {
            let n = route.params.iter().position(|param| param.name == name);
            n.map(|n| n as u32)
        };
        let mut path = Vec::new();
        for &group in inner_first.iter().rev() {
            for (part, _) in &self.groups[group].path {
                path.push(match part {
                    Part::Word(word) => Segment::Literal((*word).into()),
                    Part::One(..) => Segment::Param(None),
                    Part::Rest(_) => Segment::Rest(None),
                });
            }
        }
        for (part, _) in &route.path {
            path.push(match part {
                Part::Word(word) => Segment::Literal((*word).into()),
                Part::One(name, _) => Segment::Param(number(name)),
                Part::Rest(name) => Segment::Rest(number(name)),
            });
        }
        // Whoever says an option, from the inside out.
        let mut levels: Vec<(By, &[Said])> = vec![(By::Route, &route.options)];
        for &group in &inner_first {
            levels.push((By::Group(group), &self.groups[group].options));
        }
        let mut options = Vec::new();
        let mut host = Host::Any;
        for (name, option) in OPTIONS {
            let mut found = Vec::new();
            for &(by, said) in &levels {
                let Some(n) = said.iter().position(|one| one.name == name) else {
                    continue;
                };
                let own = (by == By::Route).then_some(route);
                if own.is_none() && !Plan::is_meant(route, name) {
                    continue;
                }
                let is_had = own.is_none_or(|route| Plan::can_have(route, name));
                let is_right = is_had && Plan::wrong(&said[n], own).is_none();
                if is_right {
                    found.push((option, by, n));
                }
                if name == "host" {
                    let at = match by {
                        By::Group(group) => group,
                        By::Route => usize::MAX - route.path_at.0 as usize,
                    };
                    host = match said[n].value {
                        Value::Host(_, text) if is_right => Host::Text(text),
                        Value::Named(name) => Host::Named(name),
                        _ => Host::At(by, at, n),
                    };
                }
                if name != "use" {
                    break;
                }
            }
            found.reverse();
            options.extend(found);
        }
        let says = |name: &str, value: Value| {
            options.iter().any(|&(_, by, n)| {
                let said = match by {
                    By::Group(group) => &self.groups[group].options[n],
                    By::Route => &route.options[n],
                };
                said.name == name && said.value == value
            })
        };
        let (is_public, is_idempotent) =
            (says("public", Value::Yes), says("idempotent", Value::Yes));
        let has_transaction =
            route.verb == Verb::Ws || Plan::is_unsafe(route) && !says("transaction", Value::No);
        inner_first.reverse();
        let guards = inner_first.iter().copied();
        let guards =
            guards.flat_map(|group| (0..self.groups[group].guards).map(move |n| (group, n)));
        Whole {
            path,
            guards: guards.collect(),
            groups: inner_first,
            options,
            is_public,
            is_safe: Plan::is_safe(route),
            has_transaction,
            is_idempotent,
            host,
        }
    }

    /// What is wrong with one parameter: the first row that applies.
    fn wrong_param(route: &RoutePlan, whole: &Whole, n: usize) -> Option<Mistake> {
        let ParamPlan { name, kind, at, .. } = route.params[n];
        let is_row = |kind| matches!(kind, Kind::Row | Kind::MaybeRow);
        let part = Plan::part(route, name);
        let by_path = match part {
            Some(Part::Rest(_)) if !matches!(kind, Kind::Text | Kind::Code) => Some("R-12.2-2"),
            Some(Part::One(..))
                if !matches!(
                    kind,
                    Kind::Text | Kind::Code | Kind::Int | Kind::Size | Kind::Row
                ) =>
            {
                Some("R-12.4-1")
            }
            _ => None,
        };
        if let Some(rule) = by_path {
            return Some((at, rule));
        }
        if let Some((of, scope_at)) = route.params[n].scope {
            let read = route.params[of];
            if !is_row(kind) || route.params[n].has_default {
                return Some((at, "R-12.4-3"));
            }
            if Plan::part(route, read.name).is_none() && !is_row(read.kind) {
                return Some((scope_at, "R-12.4-3"));
            }
        }
        if part.is_some() {
            return None;
        }
        let has_body = Plan::is_unsafe(route);
        let is_second = |is_it| Plan::free(route, is_it).next() != Some(n);
        let has_json = Plan::free(route, |kind| kind == Kind::Json)
            .next()
            .is_some();
        let rule = match kind {
            Kind::Socket if route.verb != Verb::Ws => "R-12.4-T1-3",
            Kind::Socket if is_second(|kind| kind == Kind::Socket) => "R-12.4-T1-3",
            Kind::Wish | Kind::MaybeWish
                if is_second(|kind| matches!(kind, Kind::Wish | Kind::MaybeWish)) =>
            {
                "R-12.4-T1-5"
            }
            // Whichever it is, another rule has something against it.
            Kind::Raw if Plan::is_open(route) => return None,
            Kind::Raw if !has_body => "R-12.4-T1-6",
            Kind::Json
                if !Plan::can_write(route)
                    || is_second(|kind| kind == Kind::Json)
                    || Plan::has_record(route) =>
            {
                "R-12.4-T1-7"
            }
            Kind::Raw
                if whole.has_transaction
                    || is_second(|kind| kind == Kind::Raw)
                    || Plan::has_record(route)
                    || has_json =>
            {
                "R-12.4-8"
            }
            Kind::Rows => "R-12.4-10",
            _ => return None,
        };
        Some((at, rule))
    }

    /// All mistakes in the order of the text, which is that of the
    /// definitions, too: a header stands before what is in its group.
    fn mistakes(&self, wholes: &[Whole]) -> Vec<Mistake> {
        let mut found: Vec<Mistake> = Vec::new();
        for group in &self.groups {
            let own = group.path.iter();
            let own = own.filter(|(part, _)| !matches!(part, Part::Word(_)));
            found.extend(own.map(|&(_, at)| (at, "R-12.2-1")));
            let said = group.options.iter();
            found.extend(said.filter_map(|said| Plan::wrong(said, None)));
        }
        for (n, (route, whole)) in self.routes.iter().zip(wholes).enumerate() {
            for (place, &(part, at)) in route.path.iter().enumerate() {
                let (Part::One(name, _) | Part::Rest(name)) = part else {
                    continue;
                };
                let is_rest = matches!(part, Part::Rest(_));
                let before = route.path[..place].iter();
                let is_named = |one: &(Part, u32)| matches!(one.0, Part::One(own, _) | Part::Rest(own) if own == name);
                let param = route.params.iter().position(|param| param.name == name);
                let kind = param.map(|n| route.params[n].kind);
                if is_rest && place + 1 < route.path.len() {
                    found.push((at, "R-12.2-2"));
                } else if before.clone().any(is_named) || kind.is_none() {
                    found.push((at, "R-12.2-3"));
                } else if let Part::One(_, Some(field)) = part {
                    let wrong = Plan::wrong_param(route, whole, param.unwrap_or_default());
                    let is_refused = wrong.is_some_and(|wrong| wrong.1 == "R-12.4-1");
                    let is_row = matches!(kind, Some(Kind::Row | Kind::MaybeRow));
                    if is_row && field != "room" || !is_row && !is_refused {
                        found.push((at + name.len() as u32 + 1, "R-12.4-2"));
                    }
                }
            }
            let params = 0..route.params.len();
            found.extend(params.filter_map(|n| Plan::wrong_param(route, whole, n)));
            let has_socket = route.params.iter().any(|param| param.kind == Kind::Socket);
            if route.verb == Verb::Ws && !has_socket {
                found.push((route.path_at.0, "R-12.4-T1-3"));
            }
            let earlier = self.routes[..n].iter().zip(wholes);
            let is_same = |(other, theirs): (&RoutePlan, &Whole)| {
                let same_path = theirs.path.len() == whole.path.len()
                    && theirs.path.iter().zip(&whole.path).all(|two| match two {
                        (Segment::Literal(a), Segment::Literal(b)) => a == b,
                        (Segment::Param(_), Segment::Param(_)) => true,
                        (Segment::Rest(_), Segment::Rest(_)) => true,
                        _ => false,
                    });
                other.verb == route.verb && theirs.host == whole.host && same_path
            };
            if earlier.clone().any(is_same) {
                found.push((route.path_at.0, "R-12.2-8"));
            }
            let first = whole.path.first();
            if first == Some(&Segment::Literal("assets".into())) && whole.path.len() > 1 {
                found.push((route.path_at.0, "R-14.9-1"));
            }
            let said = route.options.iter();
            found.extend(said.filter_map(|said| Plan::wrong(said, Some(route))));
        }
        found.sort_unstable();
        found
    }
}

/// How a pattern fits a path, if it does: a rank for each segment that takes
/// part, a literal before a parameter before a rest, and the parameter for each
/// hole.
fn fits(pattern: &[Segment], path: &[Piece<'_>]) -> Option<(Vec<u8>, Vec<Option<u32>>)> {
    let (mut ranks, mut holes) = (Vec::new(), Vec::new());
    let mut left = path;
    for segment in pattern {
        let (&piece, behind) = left.split_first()?;
        if left.contains(&Piece::Literal("")) {
            return None;
        }
        match (segment, piece) {
            (Segment::Literal(text), Piece::Literal(own)) if **text == *own => ranks.push(0),
            (Segment::Literal(_), _) => return None,
            (Segment::Param(n), piece) => {
                ranks.push(1);
                holes.extend((piece == Piece::Hole).then_some(*n));
            }
            (Segment::Rest(n), _) => {
                ranks.push(2);
                let all = left.iter().filter(|piece| **piece == Piece::Hole);
                holes.extend(all.map(|_| *n));
                return Some((ranks, holes));
            }
        }
        left = behind;
    }
    left.is_empty().then_some((ranks, holes))
}

fn led(routes: &[(DefId, Whole)], path: &[Piece<'_>]) -> Option<(Vec<u8>, Led)> {
    let fitting = routes.iter().filter_map(|(route, whole)| {
        let (ranks, holes) = fits(&whole.path, path)?;
        Some((ranks, *route, holes))
    });
    let mut all: Vec<_> = fitting.collect();
    all.sort();
    let (ranks, route, holes) = all.into_iter().next()?;
    Some((ranks, Led { route, holes }))
}

// ── Both beside each other ─────────────────────────────────────────────────

/// How often each kind of outcome came.
type Counts = BTreeMap<&'static str, usize>;

struct Solved {
    program: Program,
    routes: Routes,
    reports: Vec<Diagnostic>,
    /// The type that each site was given, as text.
    asked: Vec<(SiteId, Option<String>)>,
}

fn solve(text: &str) -> Solved {
    let mut draft = support::draft(text);
    assert_eq!(draft.earlier, [""; 0], "nothing else is wrong with it");
    assert!(draft.marks.is_empty(), "the model has the places itself");
    let mut asked = Vec::new();
    for site in draft.sites() {
        let ty = site_type(&mut draft.builder, site);
        let types = draft.builder.types();
        asked.push((site, ty.map(|ty| types.show(ty).to_string())));
    }
    let program = draft.finish(draft.builder.clone());
    let mut program = program.expect("the program is whole");
    fill_origins(&mut program);
    let (routes, reports) = check(&program);
    Solved {
        program,
        routes,
        reports,
        asked,
    }
}

fn compare(plan: &Plan, dice: &mut Dice, counts: &mut Counts) {
    let Solved {
        program,
        routes,
        reports,
        asked,
    } = solve(&plan.text);
    let mut count =
        |what: &'static str, holds: bool| *counts.entry(what).or_default() += usize::from(holds);

    let of_kind = |is_it: fn(&DefKind) -> bool| -> Vec<DefId> {
        let all = program.defs().iter();
        all.filter(|(_, def)| is_it(&def.kind))
            .map(|(id, _)| id)
            .collect()
    };
    let groups = of_kind(|kind| matches!(kind, DefKind::Group(_)));
    let own = of_kind(|kind| matches!(kind, DefKind::Route(_)));
    assert_eq!(
        (groups.len(), own.len()),
        (plan.groups.len(), plan.routes.len())
    );
    let guards: Vec<Vec<SiteId>> = groups
        .iter()
        .map(|&group| {
            let DefKind::Group(group) = &program.def(group).kind else {
                unreachable!("only groups were taken");
            };
            let guard = |member: &GroupMember| match member {
                GroupMember::Guard(site) => Some(*site),
                GroupMember::Def(_) => None,
            };
            group.members.iter().filter_map(guard).collect()
        })
        .collect();

    let wholes: Vec<Whole> = plan.routes.iter().map(|route| plan.whole(route)).collect();
    assert_eq!(routes.all().len(), own.len());
    for (n, (whole, header)) in wholes.iter().zip(&plan.routes).enumerate() {
        let found = &routes.all()[n];
        let site_of = |by: By, at: usize| {
            let def = match by {
                By::Group(group) => groups[group],
                By::Route => own[n],
            };
            (program.def(def).kind.options()[at].site, def)
        };
        let options: Vec<_> = whole
            .options
            .iter()
            .map(|&(option, by, at)| (option, site_of(by, at)))
            .collect();
        let expected = Route {
            def: own[n],
            verb: header.verb,
            path: whole.path.clone(),
            span: found.span,
            groups: whole.groups.iter().map(|&group| groups[group]).collect(),
            guards: whole
                .guards
                .iter()
                .map(|&(group, n)| guards[group][n])
                .collect(),
            options: found.options.clone(),
            is_public: whole.is_public,
            is_safe: whole.is_safe,
            has_transaction: whole.has_transaction,
            is_idempotent: whole.is_idempotent,
        };
        assert_eq!(*found, expected, "route {n}");
        let given = found.options.iter();
        let given: Vec<_> = given.map(|one| (one.option, (one.site, one.of))).collect();
        assert_eq!(given, options, "route {n}");
        assert_eq!((found.span.start(), found.span.end()), header.path_at);
        assert_eq!(routes.get(own[n]), Some(found));

        let inherits = |name: &str| {
            let option = RouteOption::from_name(name);
            whole
                .options
                .iter()
                .any(|one| Some(one.0) == option && one.1 != By::Route)
        };
        count("a route in four groups", whole.groups.len() == 4);
        count("two guards or more", whole.guards.len() > 1);
        count("two `use` or more", {
            let is_use = |one: &&(RouteOption, By, usize)| one.0 == RouteOption::Use;
            whole.options.iter().filter(is_use).count() > 1
        });
        count("`public` from a group", inherits("public"));
        count("`cache` from a group", inherits("cache"));
        count("`transaction` from a group", inherits("transaction"));
        count("a host from a group", inherits("host"));
        count("`public` replaced", {
            let says = |said: &[Said]| said.iter().any(|one| one.name == "public");
            says(&header.options) && whole.groups.iter().any(|&n| says(&plan.groups[n].options))
        });
        count(
            "an unsafe `get`",
            header.verb == Verb::Get && !whole.is_safe,
        );
        count("a `safe` that is no word", Plan::is_open(header));
        count(
            "no transaction",
            Plan::is_unsafe(header) && !whole.has_transaction,
        );
    }

    let mistakes = plan.mistakes(&wholes);
    let mut given: Vec<Mistake> = Vec::new();
    for report in &reports {
        given.push((report.span().start(), report.rule()));
    }
    let places: Vec<u32> = given.iter().map(|one| one.0).collect();
    assert!(
        places.is_sorted(),
        "the reports are in their order: {given:?}"
    );
    given.sort_unstable();
    assert_eq!(given, mistakes);
    for (_, rule) in mistakes {
        count(rule, true);
    }

    for (site, ty) in asked {
        let site = program.sites()[site];
        let expected = match site.kind {
            ryo_sema::hir::SiteKind::Option(name) => match program.types.text(name) {
                "public" | "safe" | "transaction" | "idempotent" => Some("bool"),
                "isolation" => Some("Isolation"),
                "timeout" => Some("duration"),
                "max_body" => Some("int"),
                "rate_limit" => Some("Rate"),
                "cors" => Some("Cors"),
                "cache" => Some("CachePolicy"),
                "host" => Some("str"),
                "error_page" => Some("(Error) -> html"),
                "use" => Some("[(Request, () -> Response) -> Response]"),
                // It depends on the parameters, which other tests look at.
                "invalid" => continue,
                _ => None,
            },
            ryo_sema::hir::SiteKind::Scope(n) => {
                let DefKind::Route(route) = &program.def(site.owner).kind else {
                    unreachable!("only a route has scopes");
                };
                let of = program.types.without_null(route.params[n as usize].ty.ty);
                let is_row = program.types.row_table(of).is_some();
                is_row.then_some("query<app.Shelf>")
            }
            _ => None,
        };
        assert_eq!(ty.as_deref(), expected);
    }

    let wholes: Vec<(DefId, Whole)> = own.iter().copied().zip(wholes).collect();
    for _ in 0..40 {
        let path = draw_path(dice, &wholes);
        let pieces: Vec<Piece<'_>> = path
            .iter()
            .map(|piece| piece.as_deref().map_or(Piece::Hole, Piece::Literal))
            .collect();
        let expected = led(&wholes, &pieces);
        let given = routes.led(&pieces);
        assert_eq!(
            given.as_ref(),
            expected.as_ref().map(|one| &one.1),
            "{pieces:?}"
        );
        let Some((ranks, _)) = expected else {
            count("a path that leads nowhere", true);
            continue;
        };
        count(
            "a path to literals alone",
            ranks.iter().all(|&rank| rank == 0),
        );
        count("a path through a parameter", ranks.contains(&1));
        count("a path into a rest", ranks.contains(&2));
        // A literal was there to be taken, and led nowhere.
        let is_left = |(n, rank): (usize, &u8)| {
            let begins = |whole: &Whole| {
                let own = whole.path.iter().take(n).zip(&ranks);
                own.zip(&pieces)
                    .all(|((segment, &rank), piece)| match (segment, piece) {
                        (Segment::Literal(text), Piece::Literal(own)) => {
                            rank == 0 && **text == **own
                        }
                        (Segment::Param(_), _) => rank == 1,
                        _ => false,
                    })
                    && matches!((whole.path.get(n), pieces.get(n)),
                    (Some(Segment::Literal(text)), Some(Piece::Literal(own))) if **text == **own)
            };
            *rank > 0 && wholes.iter().any(|(_, whole)| begins(whole))
        };
        count("a way back", ranks.iter().enumerate().any(is_left));
    }
}

/// A path near one of the patterns: most lead somewhere.
fn draw_path(dice: &mut Dice, routes: &[(DefId, Whole)]) -> Vec<Option<String>> {
    let mut path = Vec::new();
    let of = dice.below(routes.len());
    for segment in &routes[of].1.path {
        let count = match segment {
            Segment::Rest(_) => 1 + dice.below(3),
            _ => 1,
        };
        for _ in 0..count {
            path.push(match segment {
                Segment::Literal(text) if dice.often(92) => Some(text.to_string()),
                _ if dice.often(40) => None,
                _ => Some(
                    dice.pick(&["a", "b", "c", "assets", "other", ""])
                        .to_owned(),
                ),
            });
        }
    }
    if dice.often(8) {
        path.push(Some("a".to_owned()));
    }
    path
}

/// The same answers, for programs drawn from fixed seeds.
#[test]
fn random_headers_mean_what_the_model_says() {
    let begin = Instant::now();
    let mut counts = Counts::new();
    let mut programs = 0;
    for seed in 0..PROGRAMS {
        if begin.elapsed() > LIMIT {
            break;
        }
        let mut dice = Dice(seed as u64);
        let plan = plan(&mut dice);
        let run = std::panic::AssertUnwindSafe(|| compare(&plan, &mut dice, &mut counts));
        if let Err(panic) = std::panic::catch_unwind(run) {
            eprintln!("seed {seed}, of\n{}", plan.text);
            std::panic::resume_unwind(panic);
        }
        programs += 1;
    }
    eprintln!("{programs} programs in {:?}: {counts:#?}", begin.elapsed());
    let rules: BTreeSet<&str> = counts
        .keys()
        .copied()
        .filter(|one| one.starts_with("R-"))
        .collect();
    // That is the same on every machine that had the time for all of them.
    if programs == PROGRAMS {
        assert_eq!(rules.len(), 23, "every rule was broken: {rules:?}");
        let rare: Vec<_> = counts.iter().filter(|(_, count)| **count < LEAST).collect();
        assert!(rare.is_empty(), "hardly ever: {rare:?}");
    }
}
