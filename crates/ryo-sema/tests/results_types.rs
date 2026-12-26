//! Types drawn at random against a reading of the rules that writes every
//! declaration out (§6.1(3), §13.1, §24.3).
//!
//! `results_model` draws types without parameters of their own. Here most are
//! declared with some: they swap them, turn them round, use one behind an
//! alias or in a map, or only name them. What is in such a type is found by
//! putting the arguments in by hand until nothing new comes, which ends
//! because none of these grows. The few that grow have a test of their own.
//!
//! Which of several mistakes in a type is the first is asked of
//! [`Types::encoding`](ryo_sema::ty::Types::encoding), whose answer it is. That
//! there is one, and that it is one of those, is what the model says.

#![forbid(unsafe_code)]

#[path = "results_support.rs"]
mod support;

use ryo_sema::hir::{Body, Program};
use ryo_sema::ty::{Encoding, TyKind};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use support::{World, world, world_despite};

const HEAD: &str = "\
table Shelf { room: str, floor: int }
type Wish { title: str, copies: int }
enum Size { small, large }
type Pin = secret
type Same = Size
type Narrow = int(1..9)
type Num = decimal
type Forms = Form<Wish>
type Box<T> { it: T }
type Via<T> = Box<T>
type Mark<T> { n: int }
type Off<T> = Mark<T>
type Swap<A, B> { a: A, next: Swap<B, A>? }
type Turn<A, B> { n: int, next: Turn<B, A>?, own: Mark<A> }
type Last<A, B, C> { next: Last<B, C, C>?, a: A }
type Node<T> { kids: [Node<T>], it: T }
type Pair<A, B> { x: Box<A>, y: Mark<B> }
type Keys<V> { at: map<str, V> }
type Self { me: Self?, n: int }
enum Either<A, B> { left(v: A), right(v: B), none }
error Bad(why: str) -> 409
";

/// How many programs are drawn, and how many types each has.
const PROGRAMS: u64 = 60;
const TYPES: usize = 120;
/// How many names are inside each other at most.
const DEPTH: usize = 4;
/// How often each outcome comes in all of them, at least.
const LEAST: usize = 20;

/// Types without arguments.
const LEAVES: &[&str] = &[
    "int",
    "str",
    "bytes",
    "html",
    "secret",
    "Password",
    "Shelf",
    "Form<Wish>",
    "Forms",
    "Pin",
    "Response",
    "Fault",
    "Wish",
    "Size",
    "Same",
    "Narrow",
    "Self",
    "Error",
    "Path",
    "Url",
    "json",
    "id<Shelf>",
    "Num",
    "str(1..8)",
    "bytes(..9)",
    "Bad",
    "Sort",
];

/// Keys of maps, and whether each value of them is a name in JSON.
const KEYS: &[(&str, bool)] = &[
    ("str", true),
    ("int", true),
    ("date", true),
    ("id<Shelf>", true),
    ("Size", true),
    ("Same", true),
    ("Narrow", true),
    ("Sort", true),
    ("str(1..8)", true),
    ("int(1..9)", true),
    ("decimal", false),
    ("float", false),
    ("duration", false),
    ("Num", false),
    ("decimal(1..9)", false),
    ("bool", false),
];

/// Declarations with parameters, and how many these are.
const GENERIC: &[(&str, usize)] = &[
    ("Box", 1),
    ("Via", 1),
    ("Mark", 1),
    ("Off", 1),
    ("Swap", 2),
    ("Turn", 2),
    ("Last", 3),
    ("Node", 1),
    ("Pair", 2),
    ("Keys", 1),
    ("Either", 2),
    ("Page", 1),
];

/// SplitMix64.
struct Dice(u64);

impl Dice {
    fn below(&mut self, end: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((x ^ (x >> 31)) % end as u64) as usize
    }

    fn one<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())]
    }
}

/// A type as it is written.
#[derive(Debug, Clone, PartialEq)]
enum T {
    Leaf(&'static str),
    List(Box<T>),
    Maybe(Box<T>),
    /// With a key of [`KEYS`].
    Map(&'static str, Box<T>),
    Record(Vec<T>),
    Of(&'static str, Vec<T>),
    Stream(Box<T>),
    Query(Box<T>),
    Function(Box<T>),
}

fn maybe(ty: T) -> T {
    T::Maybe(Box::new(ty))
}

fn list(ty: T) -> T {
    T::List(Box::new(ty))
}

impl T {
    fn draw(dice: &mut Dice, depth: usize) -> T {
        if depth == 0 || dice.below(4) == 0 {
            // Enough of them are good that a large type may be.
            return T::Leaf(match dice.below(3) {
                0 => dice.one(&["int", "str", "Wish"]),
                _ => dice.one(LEAVES),
            });
        }
        let one = |dice: &mut Dice| Box::new(T::draw(dice, depth - 1));
        match dice.below(14) {
            0 => T::List(one(dice)),
            1 => match *one(dice) {
                T::Maybe(ty) => T::Maybe(ty),
                ty => maybe(ty),
            },
            2 => T::Map(dice.one(KEYS).0, one(dice)),
            3 => T::Record((0..1 + dice.below(3)).map(|_| *one(dice)).collect()),
            4 => T::Stream(one(dice)),
            5 => T::Query(one(dice)),
            6 if dice.below(3) == 0 => T::Function(one(dice)),
            _ => {
                let (name, count) = dice.one(GENERIC);
                T::Of(name, (0..count).map(|_| *one(dice)).collect())
            }
        }
    }

    fn text(&self) -> String {
        let all = |all: &[T]| all.iter().map(T::text).collect::<Vec<_>>().join(", ");
        match self {
            T::Leaf(text) => (*text).to_owned(),
            T::List(ty) => format!("[{}]", ty.text()),
            T::Maybe(ty) if matches!(**ty, T::Function(_)) => format!("({})?", ty.text()),
            T::Maybe(ty) => format!("{}?", ty.text()),
            T::Map(key, ty) => format!("map<{key}, {}>", ty.text()),
            T::Record(fields) => {
                let fields = fields.iter().enumerate();
                let fields = fields.map(|(n, ty)| format!("f{n}: {}", ty.text()));
                format!("{{ {} }}", fields.collect::<Vec<_>>().join(", "))
            }
            T::Of(name, args) => format!("{name}<{}>", all(args)),
            T::Stream(ty) => format!("stream<{}>", ty.text()),
            T::Query(ty) => format!("query<{}>", ty.text()),
            T::Function(ty) => format!("() -> {}", ty.text()),
        }
    }

    /// What is directly in a value of it, by the declarations of [`HEAD`].
    fn parts(&self) -> Vec<T> {
        let int = || T::Leaf("int");
        let of = |name, args: &[&T]| T::Of(name, args.iter().map(|&ty| ty.clone()).collect());
        let (name, args) = match self {
            T::Leaf("Forms") => return vec![T::Leaf("Form<Wish>")],
            T::Leaf("Pin") => return vec![T::Leaf("secret")],
            // What a function, a stream or a query gives is not in it.
            T::Leaf(_) | T::Stream(_) | T::Query(_) | T::Function(_) => return Vec::new(),
            T::List(ty) | T::Maybe(ty) | T::Map(_, ty) => return vec![(**ty).clone()],
            T::Record(fields) => return fields.clone(),
            T::Of(name, args) => (*name, &args[..]),
        };
        match (name, args) {
            ("Box", [a]) => vec![a.clone()],
            ("Via", [a]) => vec![of("Box", &[a])],
            ("Mark", [_]) => vec![int()],
            ("Off", [a]) => vec![of("Mark", &[a])],
            ("Swap", [a, b]) => vec![a.clone(), maybe(of("Swap", &[b, a]))],
            ("Turn", [a, b]) => vec![int(), maybe(of("Turn", &[b, a])), of("Mark", &[a])],
            ("Last", [a, b, c]) => vec![maybe(of("Last", &[b, c, c])), a.clone()],
            ("Node", [a]) => vec![list(of("Node", &[a])), a.clone()],
            ("Pair", [a, b]) => vec![of("Box", &[a]), of("Mark", &[b])],
            ("Keys", [a]) => vec![T::Map("str", Box::new(a.clone()))],
            ("Either", [a, b]) => vec![a.clone(), b.clone()],
            ("Page", [a]) => vec![list(a.clone()), int(), T::Leaf("str")],
            _ => panic!("{name} is declared"),
        }
    }

    /// It, and everything in it at any depth, each once.
    fn all(&self) -> Vec<T> {
        let mut all = vec![self.clone()];
        let mut next = 0;
        while let Some(ty) = all.get(next) {
            for part in ty.parts() {
                if !all.contains(&part) {
                    all.push(part);
                }
            }
            next += 1;
        }
        all
    }

    /// Whether `html` is written in it anywhere, also where no value has it.
    fn names_html(&self) -> bool {
        match self {
            T::Leaf(text) => *text == "html",
            T::List(ty)
            | T::Maybe(ty)
            | T::Map(_, ty)
            | T::Stream(ty)
            | T::Query(ty)
            | T::Function(ty) => ty.names_html(),
            T::Record(all) | T::Of(_, all) => all.iter().any(T::names_html),
        }
    }

    /// The code for a part that cannot be sent.
    fn mistake(&self) -> Option<&'static str> {
        match self {
            T::Leaf("secret" | "Password") => Some("RSP0003"),
            T::Leaf("Shelf") => Some("RSP0004"),
            T::Leaf("Response" | "Fault") | T::Stream(_) | T::Query(_) | T::Function(_) => {
                Some("RSP0005")
            }
            T::Map(key, _) => {
                let is_name = KEYS.iter().any(|&(own, is_name)| own == *key && is_name);
                (!is_name).then_some("RSP0006")
            }
            _ => None,
        }
    }

    /// Its row, and the codes of which one is reported. None is if there are
    /// none.
    fn expected(&self) -> (&'static str, Vec<&'static str>) {
        let (row, asked) = match self {
            T::Maybe(_) => return ("Data", vec!["RSP0001"]),
            T::Leaf("bytes" | "bytes(..9)") => return ("Data", vec!["RSP0002"]),
            T::Leaf("Response") => return ("Response", Vec::new()),
            T::Leaf("html") => return ("Html", Vec::new()),
            T::Stream(item) => ("Stream", &**item),
            T::Query(item) => ("Query", &**item),
            _ => ("Data", self),
        };
        let all = asked.all();
        let mut codes: Vec<_> = all.iter().filter_map(T::mistake).collect();
        if codes.is_empty() && all.contains(&T::Leaf("Form<Wish>")) {
            codes.push("RSP0007");
        }
        (row, codes)
    }
}

/// The code for the first mistake in what a route is given, by the answer of
/// the types.
fn first(program: &Program, body: &Body) -> Option<&'static str> {
    let types = &program.types;
    let ty = body.locals()[body.params[0]].ty;
    let asked = match types.kind(types.base(ty)) {
        TyKind::Stream(item) | TyKind::Query(item) => item,
        _ => ty,
    };
    match types.encoding(asked).answer {
        Encoding::Yes | Encoding::Open => None,
        Encoding::Secret | Encoding::Opaque => Some("RSP0003"),
        Encoding::Row => Some("RSP0004"),
        Encoding::NotData(_) => Some("RSP0005"),
        Encoding::MapKey => Some("RSP0006"),
    }
}

#[test]
fn drawn_types_agree_with_what_is_written_out() {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for seed in 0..PROGRAMS {
        let mut dice = Dice(seed);
        let types: Vec<T> = (0..TYPES).map(|_| T::draw(&mut dice, DEPTH)).collect();
        let mut text = String::from(HEAD);
        for (n, ty) in types.iter().enumerate() {
            let _ = writeln!(
                text,
                "fn f{n}(v: {}) -> Response {{ respond(v) }}",
                ty.text()
            );
        }
        let mut world = world(&text);
        let mut reports = world.convert().into_iter().peekable();
        for (n, ty) in types.iter().enumerate() {
            let body = world.body(&format!("f{n}"));
            let is_here = |span: ryo_base::Span| {
                span.start() >= body.span.start() && span.end() <= body.span.end()
            };
            let report = reports.next_if(|report| is_here(report.span()));
            let code = report.map(|report| report.code().to_string());
            let what = ty.text();
            let (row, codes) = ty.expected();
            match code.as_deref() {
                None => assert_eq!(codes, [""; 0], "{what}"),
                Some(code) => assert!(codes.contains(&code), "{what}: {code}, not {codes:?}"),
            }
            if let Some(code @ ("RSP0003" | "RSP0004" | "RSP0005" | "RSP0006")) = code.as_deref() {
                assert_eq!(first(&world.program, body), Some(code), "{what}");
            }
            let nodes = world.conversions(body);
            let [node] = &nodes[..] else {
                panic!("{what} has one node: {nodes:?}");
            };
            assert!(node.starts_with(row), "{what}: {node}");
            let waits = node.contains(" waits");
            match row {
                "Html" | "Query" => assert!(waits, "{what}"),
                "Stream" | "Response" => assert!(!waits, "{what}"),
                _ if ty.all().contains(&T::Leaf("html")) => assert!(waits, "{what}"),
                // Whether an argument that no value has counts is left open.
                _ => assert!(!waits || ty.names_html(), "{what}"),
            }
            let code = code.unwrap_or_else(|| "good".to_owned());
            *seen.entry(format!("{row} {code}")).or_default() += 1;
        }
        assert_eq!(reports.next(), None);
    }
    for row in ["Data", "Stream", "Query"] {
        for code in [
            "good", "RSP0003", "RSP0004", "RSP0005", "RSP0006", "RSP0007",
        ] {
            // Fewer types are streams and queries.
            let least = if row == "Data" { LEAST } else { 2 };
            let count = seen.get(&format!("{row} {code}")).copied().unwrap_or(0);
            assert!(count >= least, "{row} {code}: {count}\n{seen:#?}");
        }
    }
}

/// Types that hold themselves with larger arguments each time. What is found
/// in them stands where it is written.
#[test]
fn a_type_that_grows_is_looked_through() {
    const HEAD: &str = "\
        enum Size { small, large }\n\
        type Wish { title: str }\n\
        type Forms = Form<Wish>\n\
        type Mark<T> { n: int }\n\
        type Text<T> = str\n\
        type Grow<T> { next: Grow<[T]>?, it: T? }\n\
        type Wide<T> { next: Wide<Mark<T>>?, n: int }\n\
        type Two<A, B> { next: Two<B, [A]>?, it: A }\n\
        type Far<A, B> { next: Far<{ x: A, y: [B] }, [B]>?, m: Mark<A>, l: [B] }\n\
        type Named<T> { next: Named<[T]>?, at: map<Text<T>, int>, of: map<Size, T> }\n\
        type Both<T> = Two<T, T>\n";
    let of = |ty: &str| -> (World, Option<(String, String)>) {
        let endless = ["R-5.9-5"; 5];
        let text = format!("{HEAD}fn f(v: {ty}) -> Response {{ respond(v) }}\n");
        let mut world = world_despite(&text, &endless);
        let mut reports = world.convert();
        assert!(reports.len() < 2, "{ty}: {reports:#?}");
        let report = reports.pop();
        let said = report.map(|own| (own.code().to_string(), own.message().to_owned()));
        (world, said)
    };
    for (ty, row) in [
        ("Grow<int>", "Data `v`"),
        ("Grow<html>", "Data waits `v`"),
        ("Two<int, html>", "Data waits `v`"),
        ("Both<Wish>", "Data `v`"),
        ("Named<int>", "Data `v`"),
        // No field has the argument.
        ("Wide<Form<Wish>>", "Data `v`"),
        ("Far<Form<Wish>, int>", "Data `v`"),
    ] {
        let (world, said) = of(ty);
        assert_eq!(said, None, "{ty}");
        assert_eq!(world.conversions(world.body("f")), [row], "{ty}");
    }
    // What an argument has in it stands where that is written.
    for (ty, code, part) in [
        ("Grow<Forms>", "RSP0007", "`Form<app.Wish>` in `app.Forms`,"),
        (
            "stream<Grow<Forms>>",
            "RSP0007",
            "`Form<app.Wish>` in `app.Forms`,",
        ),
        ("Two<int, Form<Wish>>", "RSP0007", "`Form<app.Wish>`,"),
        ("Both<Form<Wish>>", "RSP0007", "`Form<app.Wish>`,"),
        ("Far<int, Form<Wish>>", "RSP0007", "`Form<app.Wish>`,"),
        ("Named<Form<Wish>>", "RSP0007", "`Form<app.Wish>`,"),
        ("Grow<secret>", "RSP0003", "`secret`,"),
        (
            "Named<{ pin: secret }>",
            "RSP0003",
            "`secret` in the field `pin`,",
        ),
    ] {
        let (_, said) = of(ty);
        let (own, message) = said.unwrap_or_else(|| panic!("{ty} is refused"));
        assert_eq!(own, code, "{ty}: {message}");
        assert!(message.contains(part), "{ty}: {message}");
    }
}
