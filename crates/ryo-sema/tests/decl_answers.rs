//! What the later tasks ask: orders, faults, the reader of types in other
//! trees, numbers; and what holds of the finished program.

#![forbid(unsafe_code)]

#[path = "decl_support.rs"]
mod support;

use ryo_base::SourceDb;
use ryo_sema::decl::number::{Number, OutOfRange, read};
use ryo_sema::decl::{Fault, Meaning, Meanings, Order, Tree, order};
use ryo_sema::hir::{DefKind, HirError};
use ryo_sema::names::Builtin;
use ryo_sema::ty::{DefId, Field, ParamOwner, Ty};
use ryo_syntax::kinds::SyntaxKind as K;
use support::{Solved, World, accepted, refused};

/// The type of each field of a declared record, with its name.
fn fields(solved: &Solved, of: &str) -> Vec<(String, ryo_sema::ty::Ty)> {
    let types = solved.types();
    let Some(ryo_sema::ty::Contents::Record(record)) = types.contents(solved.def(of)) else {
        panic!("{of} is a record");
    };
    let fields = types.fields(record.fields).expect("it has fields").iter();
    fields
        .map(|field| (types.text(field.name).to_owned(), field.ty))
        .collect()
}

#[test]
fn which_types_have_an_order() {
    let solved = accepted(
        "table T { n: int }
enum Plain { a, b }
enum Loaded { a, b(x: int) }
error Lost() -> 404
type Name = str(1..)
type Record { a: int }
type RecordAlias = Record
type Yes {
  a: bool, b: int, c: decimal, d: float, e: str, f: bytes, g: time, h: date, i: duration
  j: id<T>, k: Plain, l: [int], m: int?, n: [[Plain?]], o: Name, p: [Name](1..)
  q: decimal(scale: 2), r: Weekday, s: Label
}
type No {
  a: json, b: html, c: secret, d: Loaded, e: Lost, f: Record, g: RecordAlias, h: { a: int }
  i: map<int, int>, j: (int) -> int, k: stream<int>, l: query<int>, m: [Record], n: json?
  o: T, p: Path, q: Error, r: Page<int>, s: Socket<int, int>
}
type Open<A, B> { a: A, b: [B], c: B?, d: [[A?]] }
",
    );
    for (name, ty) in fields(&solved, "Yes") {
        assert_eq!(order(solved.types(), ty), Order::Yes, "{name}");
    }
    for (name, ty) in fields(&solved, "No") {
        assert_eq!(order(solved.types(), ty), Order::No, "{name}");
    }
    let open: Vec<u32> = fields(&solved, "Open")
        .into_iter()
        .map(|(name, ty)| match order(solved.types(), ty) {
            Order::Open(param) => param.index,
            other => panic!("{name}: {other:?}"),
        })
        .collect();
    assert_eq!(open, [0, 1, 1, 0]);
}

#[test]
fn what_is_wrong_with_type_arguments() {
    let mut solved = accepted(
        "table T { n: int }
type Rows<K, V> { rows: map<K, V> }
type Deep<A> { deep: { x: Rows<[A], int>? } }
type Ref<R> = id<R>
type Free<A> { a: A }
type Back<A> { next: Back<A>?, by: map<A, int> }
",
    );
    let (int, json) = (ryo_sema::ty::Ty::INT, ryo_sema::ty::Ty::JSON);
    let row = solved.ty("T");
    let mut fault = |name: &str, args: &[ryo_sema::ty::Ty]| {
        let def = solved.def(name);
        let ty = solved.program.types_mut().declared(def, args);
        let list = solved.program.types_mut().list(ty);
        let found = solved.answers.fault(solved.types(), ty);
        assert_eq!(solved.answers.fault(solved.types(), list), found, "{name}");
        found.map(|fault| match fault {
            Fault::NoOrder(ty) => format!("no order: {}", solved.show(ty)),
            Fault::NoTable(ty) => format!("no table: {}", solved.show(ty)),
        })
    };
    assert_eq!(fault("Rows", &[int, json]), None);
    assert_eq!(
        fault("Rows", &[json, int]).as_deref(),
        Some("no order: json")
    );
    assert_eq!(fault("Deep", &[int]), None);
    assert_eq!(fault("Deep", &[row]).as_deref(), Some("no order: T"));
    assert_eq!(fault("Ref", &[row]), None);
    assert_eq!(fault("Ref", &[int]).as_deref(), Some("no table: int"));
    assert_eq!(fault("Free", &[json]), None);
    assert_eq!(fault("Back", &[json]).as_deref(), Some("no order: json"));
    assert_eq!(fault("Back", &[int]), None);
}

/// The names of the types of a small tree.
struct Known {
    bird: DefId,
    owner: DefId,
}

impl Meanings for Known {
    fn meaning(&self, _: u32, word: &str) -> Meaning {
        match word {
            "int" => Meaning::Builtin(Builtin::Int),
            "json" => Meaning::Builtin(Builtin::Json),
            "map" => Meaning::Builtin(Builtin::Map),
            "Bird" => Meaning::Declared(self.bird),
            "T" => Meaning::Param {
                owner: ParamOwner::Def(self.owner),
                index: 0,
            },
            "nowhere" => Meaning::Other("a module"),
            _ => Meaning::Error,
        }
    }
}

/// Reads the type of the one parameter of a function in a tree of its own.
fn read_elsewhere(solved: &mut Solved, written: &str) -> (String, Vec<String>) {
    let mut sources = SourceDb::new();
    let text = format!("fn f(a: {written}) {{ }}\n");
    let start = "fn f(a: ".len() as u32;
    let file = sources.add("f.sig", text.clone()).expect("it is small");
    let parse = ryo_syntax::parse::decl::parse(&text, file);
    let names = Known {
        bird: solved.def("Bird"),
        owner: solved.def("f"),
    };
    let tree = Tree::new(&parse.tree, &text, file, 0);
    let mut reader = solved.answers.reader();
    let types = solved.program.types_mut();
    let found = reader.read(types, &sources, &tree, start, &names, false);
    let found = found.expect("a type begins there");
    assert!(
        reader
            .read(types, &sources, &tree, 0, &names, false)
            .is_none()
    );
    let reports = found.diagnostics.iter().map(|one| {
        let range = one.span().start() as usize..one.span().end() as usize;
        assert_eq!(one.span().file, file);
        format!("{} at `{}`", one.rule(), &text[range])
    });
    let reports = reports.collect();
    (solved.show(found.written.ty.ty), reports)
}

#[test]
fn a_type_in_another_tree() {
    let mut solved = accepted("type Bird { ring: int, name?: str }\nfn f<T>(a: T) { }\n");
    for (written, ty) in [
        ("int", "int"),
        ("[Bird?]", "[Bird?]"),
        ("(T) -> Bird", "(f.T) -> Bird"),
        ("Bird.{ ring, name }", "{ ring: int, name?: str }"),
        ("int(1..3)", "int(1..3)"),
        ("map<T, int>", "map<f.T, int>"),
    ] {
        let read = read_elsewhere(&mut solved, written);
        assert_eq!(read, (ty.to_owned(), Vec::new()), "{written}");
    }
    for (written, ty, report) in [
        ("map<json, int>", "map<json, int>", "R-5.3-2 at `json`"),
        ("[Bird<int>]", "[<error>]", "R-5.9-2 at `Bird`"),
        ("Bird.{ nope }", "{ nope: <error> }", "R-5.8-T1-1 at `nope`"),
        ("int(3..1)", "int", "R-5.5-T1-1 at `3..1`"),
    ] {
        let read = read_elsewhere(&mut solved, written);
        assert_eq!(read, (ty.to_owned(), vec![report.to_owned()]), "{written}");
    }
    // What the names say to be a mistake has its report.
    let read = read_elsewhere(&mut solved, "Nope");
    assert_eq!(read, ("<error>".to_owned(), Vec::new()));
}

#[test]
fn numbers_as_they_are_written() {
    let one = 1_000_000_000_000_000_000_i128;
    for (kind, text, value) in [
        (K::INT, "0", Number::Int(0)),
        (K::INT, "1_000_000", Number::Int(1_000_000)),
        (K::INT, "0xff_FF", Number::Int(0xffff)),
        (K::INT, "0b1010_1", Number::Int(21)),
        (K::INT, "9223372036854775807", Number::Int(i64::MAX)),
        (K::INT, "0x7fff_ffff_ffff_ffff", Number::Int(i64::MAX)),
        (K::DECIMAL, "1.5", Number::Decimal(one * 3 / 2)),
        (K::DECIMAL, "0.000000000000000001", Number::Decimal(1)),
        (K::DECIMAL, "1_0.2_5", Number::Decimal(one * 41 / 4)),
        (
            K::DECIMAL,
            "170141183460469231731.687303715884105727",
            Number::Decimal(i128::MAX),
        ),
        (K::FLOAT, "1.5f", Number::Float(1.5)),
        (K::FLOAT, "1_0f", Number::Float(10.0)),
        (K::DURATION, "5ms", Number::Duration(5_000)),
        (K::DURATION, "5s", Number::Duration(5_000_000)),
        (K::DURATION, "5m", Number::Duration(300_000_000)),
        (K::DURATION, "5h", Number::Duration(18_000_000_000)),
        (K::DURATION, "5d", Number::Duration(432_000_000_000)),
        (K::SIZE, "5kb", Number::Size(5_120)),
        (K::SIZE, "5mb", Number::Size(5_242_880)),
        (K::SIZE, "5gb", Number::Size(5_368_709_120)),
    ] {
        assert_eq!(read(kind, text), Some(Ok(value)), "{text}");
    }
    for (kind, text, why, rule) in [
        (K::INT, "9223372036854775808", OutOfRange::Int, "R-2.6-1"),
        (K::INT, "0x8000000000000000", OutOfRange::Int, "R-2.6-1"),
        (
            K::DECIMAL,
            "0.0000000000000000000",
            OutOfRange::Decimal,
            "R-2.6-2",
        ),
        (
            K::DECIMAL,
            "170141183460469231731.687303715884105728",
            OutOfRange::Decimal,
            "R-2.6-2",
        ),
        (K::DURATION, "106751992d", OutOfRange::Duration, "R-2.6-4"),
        (K::SIZE, "8589934592gb", OutOfRange::Size, "R-2.6-5"),
    ] {
        assert_eq!(read(kind, text), Some(Err(why)), "{text}");
        assert_eq!(why.code().rule(), rule);
    }
    assert_eq!(read(K::STRING, "\"1\""), None);
}

#[test]
fn a_program_of_types_alone_is_finished() {
    let world = World::new(&[
        (
            "main.ryo",
            "use yard.{ Bird, Hut }
type A<T> { ...Bird, x: T, y: map<str, [A<T>]> }
type B = A<int>.{ ring, y? }
type C = { b: B?, f: (Bird) -> void }
enum D<T> { none, some(of: T, all: [D<T>]) }
type E = str(re\"a+\", 1..9)
type F { ...Hut, ...Money, page: Page<E>, day: Weekday }
type G = Hut.{ id, home.{ name, huts.{ home } } }
",
        ),
        (
            "yard/all.ryo",
            "pub type Bird { ring: int, name?: str, hut: id<Hut>? }
pub table Hut { name: str(1..) unique, home: Home?, birds: [Bird], index(name, home) }
pub table Home { name: str key, huts: [Hut], tags: [Tag] via HomeTag }
pub table Tag as \"tags\" { label: str }
pub table HomeTag { home: Home cascade, tag: Tag, unique(home, tag) }
error Lost(bird: Bird, why: str) -> 404
",
        ),
    ])
    .manifests(&[(
        "core/base.sig",
        "prelude base

/// Money.
type Money { cents: int }

/// A part of a list.
type Page<T> { items: [T], next: str? }

/// A day of the week.
enum Weekday { monday, tuesday }

/// A connection.
type Socket<In, Out>
    kind handle
    native std_base_socket
",
    )]);
    let solved = world.solve();
    assert_eq!(solved.all_reports(), [""; 0]);
    let program = solved.program.finish().expect("nothing is left to do");
    assert!(program.verify().is_ok());
}

#[test]
fn what_is_left_to_do_for_other_programs() {
    let solved = accepted(
        "type A { a: int = 1 }
fn f(a: A) -> int { 1 }
",
    );
    let errors = solved
        .program
        .finish_unchecked()
        .verify()
        .expect_err("bodies are missing");
    assert!(
        errors
            .iter()
            .any(|one| matches!(one, HirError::BodyMissing { .. })),
        "{errors:?}"
    );
}

#[test]
fn a_library_with_a_mistake_is_a_defect() {
    for (entry, report) in [
        ("type A { a: Nope }", "R-5.1-P2"),
        ("type A { ...int }", "R-5.4-5"),
        ("type A { a: A }", "R-6.2-4"),
        ("error A(a: () -> int) -> 400", "R-6.1-2"),
        ("type A { a: map<json, int> }", "R-5.3-2"),
    ] {
        let manifest = format!("prelude base\n\n/// A.\n{entry}\n");
        let world = World::new(&[("main.ryo", "type B { b: Nope }\n")])
            .manifests(&[("core/base.sig", &manifest)]);
        let defect = world.try_solve().expect_err(entry);
        let said = format!("{defect}");
        let rules: Vec<_> = defect
            .reports
            .iter()
            .map(|one| one.rule().to_owned())
            .collect();
        assert_eq!(rules, [report], "{entry}: {said}");
        assert!(said.contains(defect.reports[0].message()), "{said}");
    }
}

#[test]
fn the_kinds_of_the_definitions() {
    let solved = accepted("type A { a: int }\nfn f() { }\nlet n = 1\ntable T { a: int }\n");
    let program = solved.program.program();
    let kind = |name| &program.def(solved.def(name)).kind;
    assert!(matches!(kind("A"), DefKind::Type(_)));
    assert!(matches!(kind("T"), DefKind::Table(_)));
    // Those of the others are the concern of later tasks.
    let (f, n) = (solved.def("f"), solved.def("n"));
    let errors = solved.program.finish().expect_err("two are missing");
    for def in [f, n] {
        assert!(errors.contains(&HirError::KindMissing(def)), "{errors:?}");
    }
}

#[test]
fn reports_name_what_was_written() {
    let solved = refused(
        "type Bird { ring: int }\ntype A { a: ^Bird<int>, b: map<^{ a: int }, int> }\n",
        &["R-5.9-2", "R-5.3-2"],
    );
    let said: Vec<&str> = solved.diagnostics.iter().map(|one| one.message()).collect();
    assert_eq!(
        said,
        [
            "`Bird` takes no type arguments, and is given 1 type argument",
            "`{ a: int }` has no order, so it cannot be the key of a map",
        ]
    );
}

#[test]
fn a_table_is_asked_for_through_two_declarations() {
    refused(
        "type Ref<T> { a: id<T> }
type Two<T> { b: Ref<T> }
type X { x: Two<^int> }
",
        &["R-5.1-T1-10"],
    );
}

#[test]
fn a_type_parameter_is_asked_for_in_each_place() {
    // `No` asks nothing of its argument. That says nothing about `Key`, which
    // is given the same one.
    refused(
        "type No<T> { a: T }
type Key<T> { a: map<T, int> }
type Both<T> { a: No<T>, b: Key<T> }
type Turned<T> { a: Key<T>, b: No<T> }
type X = Both<^json>
type Y = Turned<^json>
",
        &["R-5.3-2"; 2],
    );
}

#[test]
fn a_key_with_a_mistake_has_one_report() {
    refused(
        "type A { a: ^Nope }
type B { a: map<{ a: ^Nope }, int>, b: map<A, int> }
",
        &["R-4.4-2"; 2],
    );
}

#[test]
fn the_first_fault_is_the_one_that_is_written_first() {
    let mut solved = accepted(
        "type M<K> { of: map<K, int> }
type P<A, B> { a: M<A>, b: M<B> }
",
    );
    let (pair, map) = (solved.def("P"), solved.def("M"));
    let types = solved.program.types_mut();
    let [x, y] = ["x", "y"].map(|name| {
        let field = Field::required(types.name(name), Ty::INT);
        types.record(&[field])
    });
    let both = types.declared(pair, &[x, y]);
    let of_list = types.declared(map, &[y]);
    let inner = types.map(Ty::JSON, of_list);
    let nested = types.map(Ty::STR, inner);
    let [first, then] = ["first", "then"].map(|name| types.name(name));
    let row = types.record(&[Field::required(first, both), Field::required(then, nested)]);
    let types = solved.types();
    let fault = |ty| solved.answers.fault(types, ty);
    assert_eq!(fault(both), Some(Fault::NoOrder(x)));
    assert_eq!(fault(nested), Some(Fault::NoOrder(Ty::JSON)));
    assert_eq!(fault(row), Some(Fault::NoOrder(x)));
}
