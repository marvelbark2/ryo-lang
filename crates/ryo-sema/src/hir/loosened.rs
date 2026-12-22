//! Row 6 of §5.11 inside types of every shape, wherever the verifier asks for
//! it: in the conversion itself, in the one of a record, in both kinds of
//! spread and where values meet. Types that reach themselves, that share
//! their parts, that grow and that are as deep as §1.4 allows are among them,
//! and each question about them has an answer.

use super::mistyped::{Pen, verdict};
use super::*;
use crate::ty::{
    Condition, Contents, DeclKind, DefId, Field, Invariant, Name, RecordDecl, Ty, TypeRef,
};
use ryo_base::Symbol;
use std::sync::mpsc;
use std::time::Duration;

/// The nesting that §1.4 allows.
pub(super) const LEVELS: usize = 256;

/// A value of one type that is needed as another, in one of the places where
/// it may lose refinements.
type Place = (&'static str, fn(&mut Pen<'_>, Ty, Ty) -> ExprId);

const PLACES: [Place; 8] = [
    ("a conversion", |p, from, to| {
        let value = p.of("a", from);
        p.convert(to, value, Conversion::Unrefine)
    }),
    ("the conversion of a record", |p, from, to| {
        let (v, y) = (p.name("v"), p.name("y"));
        let types = p.w.p.types_mut();
        let from = types.record(&[Field::required(v, from), Field::required(y, Ty::STR)]);
        let to = types.record(&[Field::required(v, to)]);
        let value = p.of("a", from);
        let (dropped, filled) = (vec![y], Vec::new());
        p.convert(to, value, Conversion::Record { dropped, filled })
    }),
    ("a spread in a record", |p, from, to| {
        let (from, to) = (holding(p, from), holding(p, to));
        let entries = vec![RecordEntry::Spread(p.of("a", from))];
        let defaults = Vec::new();
        p.x(to, ExprKind::Record { entries, defaults })
    }),
    ("a spread in a projection", |p, from, to| {
        let (from, to) = (holding(p, from), holding(p, to));
        let (subject, name, span) = (p.of("a", from), p.name("it"), p.span);
        let origin = LocalOrigin::It(ItRole::Subject);
        let it = p.b.local(name, from, span, origin);
        let kind = ExprKind::Project {
            subject,
            it,
            entries: vec![ProjectEntry::Spread(TypeRef { ty: to, span })],
        };
        p.x(to, kind)
    }),
    ("a side of a comparison", |p, from, to| {
        let (left, right) = (p.of("a", to), p.of("b", from));
        let right = p.convert(to, right, Conversion::Unrefine);
        p.compare(BinaryOp::Eq, left, right)
    }),
    ("a value for null", |p, from, to| {
        let nullable = p.nullable(to);
        let (left, right) = (p.of("a", nullable), p.of("b", from));
        let right = p.convert(to, right, Conversion::Unrefine);
        let op = LogicOp::Coalesce;
        p.x(to, ExprKind::Logic { op, left, right })
    }),
    ("what is looked for", |p, from, to| {
        let list = p.list(to);
        let (value, values) = (p.of("a", from), p.of("b", list));
        let value = p.convert(to, value, Conversion::Unrefine);
        p.within(value, values)
    }),
    ("lists that are added", |p, from, to| {
        let (from, to) = (p.list(from), p.list(to));
        let (left, right) = (p.of("a", to), p.of("b", from));
        let right = p.convert(to, right, Conversion::Unrefine);
        let op = BinaryOp::Add;
        p.x(to, ExprKind::Binary { op, left, right })
    }),
];

/// `{ v: ty }`.
fn holding(p: &mut Pen<'_>, ty: Ty) -> Ty {
    let v = p.name("v");
    p.w.p.types_mut().record(&[Field::required(v, ty)])
}

/// Two types, the first of which becomes the second by row 6. In the wrong
/// program one of them differs in something else.
type Pair = (&'static str, fn(&mut Pen<'_>) -> (Ty, Ty));

/// `type <name> { next: <name>?, x: <x> }`.
pub(super) fn chain(p: &mut Pen<'_>, name: &str, x: Ty) -> Ty {
    let def = p.w.declare(DeclKind::Record, name, &[]);
    let own = p.w.p.types_mut().declared(def, &[]);
    let next = p.nullable(own);
    p.w.fill(def, &[("next", next), ("x", x)]);
    settled(p);
    own
}

/// The first of two like that, each with the other one as its `next`.
fn ring(p: &mut Pen<'_>, names: [&str; 2], [x, y]: [Ty; 2]) -> Ty {
    let defs = names.map(|name| p.w.declare(DeclKind::Record, name, &[]));
    let [one, other] = defs.map(|def| p.w.p.types_mut().declared(def, &[]));
    let (to_one, to_other) = (p.nullable(one), p.nullable(other));
    p.w.fill(defs[0], &[("next", to_other), ("x", x)]);
    p.w.fill(defs[1], &[("next", to_one), ("x", y)]);
    settled(p);
    one
}

/// `type <name><T> { … }`, or an enum with a case like that, whose fields
/// `make` says.
pub(super) fn generic(
    p: &mut Pen<'_>,
    kind: DeclKind,
    name: &str,
    make: fn(&mut Pen<'_>, DefId, Ty) -> Vec<(&'static str, Ty)>,
) -> DefId {
    let def = p.w.declare(kind, name, &["T"]);
    let param = p.w.p.types_mut().decl_param(def, 0);
    let fields = make(p, def, param);
    p.w.fill(def, &fields);
    settled(p);
    def
}

pub(super) fn settled(p: &mut Pen<'_>) {
    assert_eq!(p.w.p.types_mut().settle(), []);
}

pub(super) fn of(p: &mut Pen<'_>, def: DefId, arg: Ty) -> Ty {
    p.w.p.types_mut().declared(def, &[arg])
}

/// `[ty](1..high)`.
pub(super) fn counted(p: &mut Pen<'_>, ty: Ty, high: i64) -> Ty {
    let list = p.list(ty);
    p.w.p.types_mut().refined(list, &[count(1, Some(high))])
}

fn count(low: i64, high: Option<i64>) -> Condition {
    Condition::Count {
        low: Some(low),
        high,
        inclusive: true,
    }
}

/// `type Span<T> { x: T, require … }`, whose line holds for the types that are
/// asked about.
fn span(p: &mut Pen<'_>, args: &[Ty]) -> DefId {
    let def = p.w.declare(DeclKind::Record, "Span", &["T"]);
    let at = p.w.p.program().def(def).span;
    let site = p.w.p.site(def, SiteKind::Invariant, at);
    let x = p.name("x");
    let types = p.w.p.types_mut();
    let (param, own) = (types.decl_param(def, 0), types.decl_params(def)[0]);
    let fields = types.record(&[Field::required(x, param)]);
    let message = "m".into();
    let invariants = vec![Invariant { site, message }];
    types.set_contents(def, Contents::Record(RecordDecl { fields, invariants }));
    let part = |kind, name: Option<Symbol>, ty: Option<Ty>| HeaderPart {
        kind,
        name: name.map(|symbol| Name { symbol, span: at }),
        ty: ty.map(|ty| TypeRef { ty, span: at }),
        span: at,
    };
    let parts = vec![
        part(PartKind::TypeParam, Some(own), None),
        part(PartKind::Field(None), Some(x), Some(param)),
        part(PartKind::Invariant, None, None),
    ];
    p.w.p.set_kind(def, DefKind::Type(TypeDecl { parts }));
    settled(p);
    for &arg in args {
        let mut b = BodyBuilder::new(BodyOwner::Site(site), BodyKind::Invariant, at);
        let holds = b.expr(Ty::ERROR, at, ExprKind::Error(Vec::new()));
        let mut body = b.finish(holds, Ty::BOOL, p.w.p.types()).unwrap();
        body.type_args = vec![arg];
        p.w.p.body(body);
    }
    def
}

/// `Atom<arg>`, a handle of the library.
fn atom(p: &mut Pen<'_>, arg: Ty) -> Ty {
    let def = p.w.atom;
    of(p, def, arg)
}

/// `{ next: <def><[T]>?, x: T }`, whose arguments grow.
pub(super) fn growing(p: &mut Pen<'_>, def: DefId, param: Ty) -> Vec<(&'static str, Ty)> {
    let deeper = p.list(param);
    let deeper = of(p, def, deeper);
    vec![("next", p.nullable(deeper)), ("x", param)]
}

/// `Endless<int>` of `type Endless<T> { next: Endless<[T]>?, x: <x> }`: at every
/// step it has the fields of a [`chain`] with this `x`, and there is no last
/// one.
fn endless(p: &mut Pen<'_>, x: Ty) -> Ty {
    let def = p.w.declare(DeclKind::Record, "Endless", &["T"]);
    let param = p.w.p.types_mut().decl_param(def, 0);
    let deeper = p.list(param);
    let deeper = of(p, def, deeper);
    let next = p.nullable(deeper);
    p.w.fill(def, &[("next", next), ("x", x)]);
    settled(p);
    of(p, def, Ty::INT)
}

/// A record of [`LEVELS`] levels, each with the one below it twice.
pub(super) fn doubled(p: &mut Pen<'_>, bottom: Ty) -> Ty {
    let (a, b) = (p.name("a"), p.name("b"));
    let types = p.w.p.types_mut();
    (0..LEVELS).fold(bottom, |below, _| {
        types.record(&[Field::required(a, below), Field::required(b, below)])
    })
}

const PAIRS: &[Pair] = &[
    ("a number", |p| (p.refined(1), p.or(Ty::INT, Ty::STR))),
    ("a list, a map, a nullable type and a stream", |p| {
        let (from, to) = (p.refined(1), p.or(Ty::INT, Ty::STR));
        let mut all = [from, to].map(|ty| {
            let (list, nullable) = (p.list(ty), p.nullable(ty));
            let types = p.w.p.types_mut();
            let (map, stream) = (types.map(ty, list), types.stream(nullable));
            let (m, s) = (p.name("m"), p.name("s"));
            let fields = [Field::required(m, map), Field::required(s, stream)];
            p.w.p.types_mut().record(&fields)
        });
        // The order of the fields says nothing.
        let types = p.w.p.types_mut();
        let turned: Vec<Field> = types
            .fields(all[1])
            .unwrap()
            .iter()
            .rev()
            .copied()
            .collect();
        all[1] = types.record(&turned);
        (all[0], all[1])
    }),
    ("an alias of a list", |p| {
        let refined = p.refined(1);
        let ids = p.w.declare(DeclKind::Alias, "Ids", &[]);
        let list = p.list(refined);
        p.w.fill(ids, &[("", list)]);
        settled(p);
        let from = p.w.p.types_mut().declared(ids, &[]);
        let to = p.or(Ty::INT, Ty::STR);
        (from, p.list(to))
    }),
    ("a list that stays as long", |p| {
        // What is in it loses a refinement, and it keeps its own.
        let refined = p.refined(1);
        let from = counted(p, refined, 5);
        (from, counted(p, Ty::INT, p.or(5, 4)))
    }),
    ("a list whose length nobody has looked at", |p| {
        let refined = p.refined(1);
        let from = p.list(refined);
        let (list, short) = (p.list(Ty::INT), counted(p, Ty::INT, 5));
        (from, p.or(list, short))
    }),
    ("a list with two conditions", |p| {
        // To lose one of them is no row 6: neither type is the base of the
        // other one.
        let refined = p.refined(1);
        let both = [count(1, Some(5)), count(2, None)];
        let (list, ints) = (p.list(refined), p.list(Ty::INT));
        // In which order they are written makes no difference.
        let turned = [both[1], both[0]];
        let kept = p.or(&turned[..], &both[..1]);
        let types = p.w.p.types_mut();
        (types.refined(list, &both), types.refined(ints, kept))
    }),
    ("a map that stays as large, with such lists", |p| {
        // One that may be larger is another type as well.
        let refined = p.refined(1);
        let from = counted(p, refined, 5);
        let to = counted(p, Ty::INT, 5);
        let high = p.or(5, 6);
        let types = p.w.p.types_mut();
        let [from, to] = [(refined, from, 5), (Ty::INT, to, high)].map(|(key, list, high)| {
            let map = types.map(key, list);
            types.refined(map, &[count(1, Some(high))])
        });
        (from, to)
    }),
    ("a declared record with such a list", |p| {
        let refined = p.refined(1);
        let lines = generic(p, DeclKind::Record, "Lines", |p, _, param| {
            vec![("x", counted(p, param, 5))]
        });
        let to = p.or(Ty::INT, Ty::STR);
        (of(p, lines, refined), of(p, lines, to))
    }),
    ("an enum with such a list", |p| {
        let refined = p.refined(1);
        let lines = generic(p, DeclKind::Enum, "Lines", |p, _, param| {
            vec![("x", counted(p, param, 5))]
        });
        let to = p.or(Ty::INT, Ty::STR);
        (of(p, lines, refined), of(p, lines, to))
    }),
    ("two that reach themselves through such lists", |p| {
        let refined = p.refined(1);
        let high = p.or(5, 4);
        let [from, to] = [("A", refined, 5), ("B", Ty::INT, high)].map(|(name, x, high)| {
            let def = p.w.declare(DeclKind::Record, name, &[]);
            let own = p.w.p.types_mut().declared(def, &[]);
            let below = counted(p, own, high);
            p.w.fill(def, &[("below", below), ("x", x)]);
            settled(p);
            own
        });
        (from, to)
    }),
    ("a declared record with a line of its own", |p| {
        // The line is another one for each type that is put in.
        let refined = p.refined(1);
        let def = span(p, &[refined, Ty::INT]);
        let (from, to) = (of(p, def, refined), of(p, def, Ty::INT));
        let plain = p.record(Ty::INT, false);
        (from, p.or(plain, to))
    }),
    ("two that reach themselves", |p| {
        let refined = p.refined(1);
        let from = chain(p, "A", refined);
        (from, chain(p, "B", p.or(Ty::INT, Ty::STR)))
    }),
    ("two that reach themselves and differ in nothing", |p| {
        let from = chain(p, "A", Ty::INT);
        (from, chain(p, "B", p.or(Ty::INT, Ty::STR)))
    }),
    ("one that reaches itself in one step and one in two", |p| {
        let refined = p.refined(1);
        let from = chain(p, "A", refined);
        let last = p.or(Ty::INT, Ty::STR);
        (from, ring(p, ["B", "C"], [Ty::INT, last]))
    }),
    ("one below its own name", |p| {
        // `Tree<int(1..9)>` for a `Tree<int>`: one declaration.
        let refined = p.refined(1);
        let tree = generic(p, DeclKind::Record, "Tree", |p, def, param| {
            let own = of(p, def, param);
            vec![("below", p.list(own)), ("x", param)]
        });
        let to = p.or(Ty::INT, Ty::STR);
        (of(p, tree, refined), of(p, tree, to))
    }),
    ("the payload of an enum", |p| {
        let refined = p.refined(1);
        let tree = generic(p, DeclKind::Enum, "Tree", |p, def, param| {
            let own = of(p, def, param);
            vec![("below", p.list(own)), ("x", param)]
        });
        let to = p.or(Ty::INT, Ty::STR);
        (of(p, tree, refined), of(p, tree, to))
    }),
    ("two enums", |p| {
        // An enum is known by its declaration, whatever its cases are.
        let refined = p.refined(1);
        let make: fn(&mut Pen<'_>, DefId, Ty) -> _ = |_, _, param| vec![("x", param)];
        let one = generic(p, DeclKind::Enum, "One", make);
        let other = generic(p, DeclKind::Enum, "Other", make);
        (of(p, one, refined), of(p, p.or(one, other), Ty::INT))
    }),
    ("an argument of a handle that is the same", |p| {
        let refined = p.refined(1);
        let to = p.or(refined, Ty::INT);
        let (from, to) = (atom(p, refined), atom(p, to));
        // Beside it, something does lose a refinement.
        let (a, x) = (p.name("a"), p.name("x"));
        let types = p.w.p.types_mut();
        let [from, to] = [(from, refined), (to, Ty::INT)]
            .map(|(held, ty)| types.record(&[Field::required(a, held), Field::required(x, ty)]));
        (from, to)
    }),
    ("a declared record with a handle in it", |p| {
        let refined = p.refined(1);
        let plain = generic(p, DeclKind::Record, "Plain", |_, _, param| {
            vec![("x", param)]
        });
        let held = generic(p, DeclKind::Record, "Held", |p, _, param| {
            vec![("x", atom(p, param))]
        });
        let def = p.or(plain, held);
        (of(p, def, refined), of(p, def, Ty::INT))
    }),
    ("an enum with a handle in it", |p| {
        let refined = p.refined(1);
        let plain = generic(p, DeclKind::Enum, "Plain", |_, _, param| vec![("x", param)]);
        let held = generic(p, DeclKind::Enum, "Held", |p, _, param| {
            vec![("x", atom(p, param))]
        });
        let def = p.or(plain, held);
        (of(p, def, refined), of(p, def, Ty::INT))
    }),
    ("an argument that an enum leaves out", |p| {
        // What is in the enum says nothing about it, but the type does.
        let refined = p.refined(1);
        let bare = generic(p, DeclKind::Enum, "Bare", |_, _, _| vec![("x", Ty::INT)]);
        let to = p.or(Ty::INT, Ty::STR);
        (of(p, bare, refined), of(p, bare, to))
    }),
    ("a query", |p| {
        let (from, to) = (p.refined(1), p.or(Ty::INT, Ty::STR));
        let types = p.w.p.types_mut();
        (types.query(from), types.query(to))
    }),
    ("the parameter of a function", |p| {
        // Function types are assignable only where they are the same.
        let refined = p.refined(1);
        let taken = p.or(refined, Ty::INT);
        let (f, x) = (p.name("f"), p.name("x"));
        let types = p.w.p.types_mut();
        let [from, to] = [(refined, refined), (taken, Ty::INT)].map(|(taken, ty)| {
            let function = types.function(&[taken], Ty::VOID);
            types.record(&[Field::required(f, function), Field::required(x, ty)])
        });
        (from, to)
    }),
    ("a record of 256 levels that share what is below", |p| {
        let refined = p.refined(1);
        let from = doubled(p, refined);
        (from, doubled(p, p.or(Ty::INT, Ty::STR)))
    }),
    ("a record of 256 levels below names of its own", |p| {
        let refined = p.refined(1);
        let pair = generic(p, DeclKind::Record, "Pair", |_, _, param| {
            vec![("a", param), ("b", param)]
        });
        let last = p.or(Ty::INT, Ty::STR);
        let [from, to] =
            [refined, last].map(|bottom| (0..LEVELS).fold(bottom, |below, _| of(p, pair, below)));
        (from, to)
    }),
    ("one that grows, which is the same", |p| {
        // Beside it, something does lose a refinement.
        let refined = p.refined(1);
        let one = generic(p, DeclKind::Record, "One", growing);
        let other = generic(p, DeclKind::Record, "Other", growing);
        let (from, to) = (of(p, one, Ty::INT), of(p, p.or(one, other), Ty::INT));
        let (g, x) = (p.name("g"), p.name("x"));
        let types = p.w.p.types_mut();
        let [from, to] = [(from, refined), (to, Ty::INT)]
            .map(|(held, ty)| types.record(&[Field::required(g, held), Field::required(x, ty)]));
        (from, to)
    }),
    ("one that grows, with other arguments", |p| {
        let refined = p.refined(1);
        let ends = generic(p, DeclKind::Record, "Ends", |_, _, param| {
            vec![("x", param)]
        });
        let grows = generic(p, DeclKind::Record, "Grows", growing);
        let def = p.or(ends, grows);
        (of(p, def, refined), of(p, def, Ty::INT))
    }),
    ("one that grows, for one that reaches itself", |p| {
        let refined = p.refined(1);
        let to = chain(p, "B", Ty::INT);
        let (ends, grows) = (chain(p, "A", refined), endless(p, refined));
        (p.or(ends, grows), to)
    }),
    ("one that reaches itself, for one that grows", |p| {
        let refined = p.refined(1);
        let from = chain(p, "A", refined);
        let (ends, grows) = (chain(p, "B", Ty::INT), endless(p, Ty::INT));
        (from, p.or(ends, grows))
    }),
    ("an enum that grows, with other arguments", |p| {
        let refined = p.refined(1);
        let ends = generic(p, DeclKind::Enum, "Ends", |_, _, param| vec![("x", param)]);
        let grows = generic(p, DeclKind::Enum, "Grows", growing);
        let def = p.or(ends, grows);
        (of(p, def, refined), of(p, def, Ty::INT))
    }),
];

/// Why a question has no answer.
#[derive(Debug)]
pub(super) enum Silence {
    Endless,
    Panicked,
}

/// What `f` answers, on a thread of its own: a question without an end is a
/// failure like others.
pub(super) fn in_time<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Silence> {
    let (answer, answered) = mpsc::channel();
    std::thread::spawn(move || answer.send(f()));
    let limit = Duration::from_secs(20);
    answered.recv_timeout(limit).map_err(|error| match error {
        mpsc::RecvTimeoutError::Timeout => Silence::Endless,
        mpsc::RecvTimeoutError::Disconnected => Silence::Panicked,
    })
}

#[test]
fn a_type_loses_refinements_wherever_a_value_may() {
    let is_type = |error: &HirError| matches!(error, HirError::WrongType { .. });
    let mut missed = Vec::new();
    'pairs: for &(what, pair) in PAIRS {
        for ((place, make), wrong) in PLACES.iter().flat_map(|&at| [(at, false), (at, true)]) {
            let ask = move || {
                let both = |p: &mut Pen<'_>| {
                    let (from, to) = pair(p);
                    make(p, from, to)
                };
                verdict(both, wrong)
            };
            let said = match &in_time(ask) {
                // A thread without an end goes on, and the rest would wait as
                // long, so one is enough.
                Err(Silence::Endless) => {
                    missed.push(format!("no answer: {what}, {place}, {wrong}"));
                    break 'pairs;
                }
                Err(Silence::Panicked) => "a panic",
                Ok(found) if !wrong && !found.is_empty() => &format!("refused for {found:?}"),
                Ok(found) if wrong && !found.iter().any(is_type) => "accepted",
                Ok(_) => continue,
            };
            missed.push(format!("{said}: {what}, {place}, {wrong}"));
        }
    }
    assert!(missed.is_empty(), "{missed:#?}");
}

/// Three types of one shape, each made with the two that belong to it.
type Shape = (&'static str, fn(&mut Pen<'_>, [[Ty; 2]; 3]) -> [Ty; 3]);

/// `{ x: …, y: … }`.
fn plain(p: &mut Pen<'_>, [x, y]: [Ty; 2]) -> Ty {
    let (a, b) = (p.name("x"), p.name("y"));
    let types = p.w.p.types_mut();
    types.record(&[Field::required(a, x), Field::required(b, y)])
}

const SHAPES: &[Shape] = &[
    ("a record", |p, all| all.map(|both| plain(p, both))),
    ("a list that stays as long", |p, all| {
        all.map(|both| {
            let record = plain(p, both);
            counted(p, record, 5)
        })
    }),
    ("a part that is there twice", |p, all| {
        // Once what both have goes, in the wrong program, and once it stays.
        let [_, shared] = all[0];
        all.map(|[x, y]| {
            let parts = [y, shared].map(|y| plain(p, [x, y]));
            plain(p, parts)
        })
    }),
    ("the same the other way round", |p, all| {
        let [_, shared] = all[0];
        all.map(|[x, y]| {
            let parts = [shared, y].map(|y| plain(p, [x, y]));
            plain(p, parts)
        })
    }),
    ("a map", |p, all| {
        all.map(|[key, value]| p.w.p.types_mut().map(key, value))
    }),
    ("an enum", |p, all| {
        let one = generic(p, DeclKind::Enum, "One", |p, _, param| {
            vec![("x", p.nullable(param))]
        });
        all.map(|both| {
            let record = plain(p, both);
            of(p, one, record)
        })
    }),
    ("a declaration that reaches itself", |p, all| {
        let tree = generic(p, DeclKind::Record, "Tree", |p, def, param| {
            let own = of(p, def, param);
            vec![("below", p.list(own)), ("x", param)]
        });
        all.map(|both| {
            let record = plain(p, both);
            of(p, tree, record)
        })
    }),
    ("three that reach themselves", |p, all| {
        let mut names = ["A", "B", "C"].into_iter();
        all.map(|both| {
            let record = plain(p, both);
            chain(p, names.next().unwrap(), record)
        })
    }),
    ("256 levels that share what is below", |p, all| {
        all.map(|both| {
            let record = plain(p, both);
            doubled(p, record)
        })
    }),
];

/// Where both of two values lose a refinement, they keep the one that both
/// have, at whatever depth it is.
#[test]
fn what_two_values_have_in_common_stays() {
    for &(what, shape) in SHAPES {
        for wrong in [false, true] {
            let both = move |p: &mut Pen<'_>| {
                let (one, two) = (p.refined(1), p.refined(2));
                let shared = p.or(one, Ty::INT);
                let [left, right, to] = shape(p, [[one, one], [two, one], [Ty::INT, shared]]);
                let [left, right] = [("a", left), ("b", right)].map(|(name, ty)| {
                    let value = p.of(name, ty);
                    p.convert(to, value, Conversion::Unrefine)
                });
                p.compare(BinaryOp::Eq, left, right)
            };
            let found = in_time(move || verdict(both, wrong)).expect("an answer");
            let is_type = |error: &HirError| matches!(error, HirError::WrongType { .. });
            assert_eq!(!found.is_empty(), wrong, "{what}: {found:?}");
            assert!(found.iter().all(is_type), "{what}: {found:?}");
        }
    }
}

/// Two values that come back to themselves in one step become a type that does
/// so as well. One with a second name on the way holds the same values, but
/// nobody asks for that name.
#[test]
fn what_two_values_become_has_no_more_names_than_they() {
    for wrong in [false, true] {
        let both = |p: &mut Pen<'_>| {
            let (one, two) = (p.refined(1), p.refined(2));
            let (left, right) = (chain(p, "A", one), chain(p, "B", two));
            let to = if p.wrong {
                ring(p, ["C", "D"], [Ty::INT; 2])
            } else {
                chain(p, "C", Ty::INT)
            };
            let [left, right] = [("a", left), ("b", right)].map(|(name, ty)| {
                let value = p.of(name, ty);
                p.convert(to, value, Conversion::Unrefine)
            });
            p.compare(BinaryOp::Eq, left, right)
        };
        let found = in_time(move || verdict(both, wrong)).expect("an answer");
        let is_type = |error: &HirError| matches!(error, HirError::WrongType { .. });
        assert_eq!(!found.is_empty(), wrong, "{found:?}");
        assert!(found.iter().all(is_type), "{found:?}");
    }
}

/// Records that reach themselves are two types even if they differ in nothing,
/// and each may be used as the other. So one of two values is converted, and the
/// tree is the same whoever builds it: the first stays, and what is looked for
/// goes by what is looked at.
#[test]
fn of_two_records_that_differ_in_nothing_one_is_converted() {
    type Meeting = fn(&mut Pen<'_>, [ExprId; 2], Ty) -> ExprId;
    let compare: Meeting = |p, [left, right], _| p.compare(BinaryOp::Eq, left, right);
    let coalesce: Meeting = |p, [left, right], ty| {
        let op = LogicOp::Coalesce;
        p.x(ty, ExprKind::Logic { op, left, right })
    };
    let add: Meeting = |p, [left, right], ty| {
        let op = BinaryOp::Add;
        p.x(ty, ExprKind::Binary { op, left, right })
    };
    let within: Meeting = |p, [value, values], _| p.within(value, values);
    // How each of the two is made of a record, and which of them stays.
    let same: fn(&mut Pen<'_>, Ty) -> Ty = |_, ty| ty;
    let nullable: fn(&mut Pen<'_>, Ty) -> Ty = |p, ty| p.nullable(ty);
    let list: fn(&mut Pen<'_>, Ty) -> Ty = |p, ty| p.list(ty);
    let cases = [
        ("==", compare, [same, same], 0),
        ("??", coalesce, [nullable, same], 0),
        ("+", add, [list, list], 0),
        ("in", within, [same, list], 1),
    ];
    for (what, meet, [first, second], stays) in cases {
        for converted in [0, 1] {
            let both = move |p: &mut Pen<'_>| {
                let records = [chain(p, "A", Ty::INT), chain(p, "B", Ty::INT)];
                let other = records[1 - converted];
                let make = [first, second];
                let mut values = [("a", 0), ("b", 1)].map(|(name, n)| {
                    let ty = make[n](p, records[n]);
                    p.of(name, ty)
                });
                let to = make[converted](p, other);
                values[converted] = p.convert(to, values[converted], Conversion::Unrefine);
                // Both ways the result is what the second one is or becomes.
                let result = make[1](p, other);
                meet(p, values, result)
            };
            let found = in_time(move || verdict(both, false)).expect("an answer");
            assert_eq!(
                found.is_empty(),
                converted != stays,
                "{what}, {converted}: {found:?}"
            );
        }
    }
}

/// A numeric literal beside values that are all literals, or none a `decimal`,
/// keeps the type of its own and is converted by row 4. It is no `decimal` by
/// itself there.
#[test]
fn a_literal_beside_literals_is_converted() {
    let whole = |p: &mut Pen<'_>| {
        if p.wrong {
            return p.literal(LiteralKind::Int, "1", Ty::DECIMAL);
        }
        let one = p.int();
        p.convert(Ty::DECIMAL, one, Conversion::IntToDecimal)
    };
    let half = |p: &mut Pen<'_>| p.literal(LiteralKind::Decimal, "5.5", Ty::DECIMAL);
    for wrong in [false, true] {
        let two = verdict(
            |p| {
                let (left, right) = (whole(p), half(p));
                p.compare(BinaryOp::Eq, left, right)
            },
            wrong,
        );
        let three = verdict(
            |p| {
                let value = p.of("a", Ty::INT);
                let value = p.convert(Ty::DECIMAL, value, Conversion::IntToDecimal);
                let (low, high) = (whole(p), half(p));
                p.between(value, low, high)
            },
            wrong,
        );
        for found in [two, three] {
            let holds = match found[..] {
                [] => !wrong,
                [HirError::WrongType { .. }] => wrong,
                _ => false,
            };
            assert!(holds, "{wrong}: {found:?}");
        }
    }
}
