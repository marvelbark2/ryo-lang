//! What [`check`] promises, with lists of the prelude's files and of passes
//! that the tests plant.

use super::command::{Ask, Options, run_with};
use super::database::run;
use super::*;
use crate::command::{Console, Exit};
use ryo_data::check::{DatabaseCheck, Expected, Finding, Findings};
use ryo_pg::api::fake::{FakeDatabase, Recording};
use ryo_plan::common::Place;
use ryo_sema::hir::Def;
use ryo_sema::ty::{DefId, TyKind};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

const TOML: &str = "[package]\nname = \"harbour\"\nedition = \"1\"\nkind = \"lib\"\n";

fn package(files: &[(&str, &str)]) -> MemoryLayer {
    let toml = ("ryo.toml", TOML);
    [toml].into_iter().chain(files.iter().copied()).collect()
}

/// [`check_with`] over the library as it is built.
fn checked_over(
    package: &MemoryLayer,
    prelude: &[PreludeFile],
    passes: &[Pass],
) -> Result<Checked, CheckError> {
    let library = ryo_sig::std_library().expect("the manifests are right");
    check_with(package, library, prelude, passes)
}

fn planted(files: &[(&str, &str)], prelude: &[PreludeFile], passes: &[Pass]) -> Checked {
    checked_over(&package(files), prelude, passes).expect("the package can be read")
}

/// Each diagnostic as its rule and the name of its file.
fn said(checked: &Checked) -> Vec<(&str, &str)> {
    let all = checked.diagnostics.iter();
    all.map(|one| (one.rule(), checked.sources.file(one.span().file).name()))
        .collect()
}

/// Each diagnostic as its rule and the text that it is about.
fn said_of(checked: &Checked) -> Vec<(&str, &str)> {
    let all = checked.diagnostics.iter();
    all.map(|one| {
        let file = checked.sources.file(one.span().file);
        (
            one.rule(),
            file.slice(one.span().range).expect("it is in the file"),
        )
    })
    .collect()
}

fn named<'a>(checked: &'a Checked, name: &str) -> Vec<&'a Def> {
    let types = &checked.program.types;
    let is_it = |def: &&Def| def.name.is_some_and(|it| types.text(it.symbol) == name);
    let all = checked.program.defs().iter().map(|(_, def)| def);
    all.filter(is_it).collect()
}

#[test]
fn a_file_of_the_prelude_is_in_every_program() {
    let file = PreludeFile {
        path: "planted.ryo",
        text: "fn planted_in_the_prelude() -> int { 1 }\n",
    };
    let own = ("main.ryo", "fn own() -> int { 2 }\n");
    let checked = planted(&[own], &[file], PASSES);
    assert_eq!(said(&checked), []);
    assert_eq!(named(&checked, "planted_in_the_prelude").len(), 1);
    assert_eq!(named(&checked, "own").len(), 1);
    assert_eq!(checked.prelude.files().count(), 1);
    assert_eq!(
        checked.files.files().count(),
        1,
        "it is no file of the package"
    );

    let without = planted(&[own], &[], PASSES);
    assert_eq!(named(&without, "planted_in_the_prelude").len(), 0);
}

#[test]
fn a_mistake_in_the_prelude_is_reported_at_its_place() {
    let file = PreludeFile {
        path: "text/planted.ryo",
        text: "fn planted() -> int { nowhere }\n",
    };
    let checked = planted(&[], &[file], PASSES);
    let [(_, place)] = said(&checked)[..] else {
        panic!("{:?}", checked.diagnostics);
    };
    assert_eq!(place, format!("{PRELUDE}text/planted.ryo"));
}

#[test]
fn a_file_of_the_prelude_that_does_not_parse_is_reported() {
    let file = PreludeFile {
        path: "planted.ryo",
        text: "fn planted( {}\n",
    };
    let checked = planted(&[("main.ryo", "fn own() {}\n")], &[file], PASSES);
    let said = said(&checked);
    assert!(!said.is_empty());
    let place = format!("{PRELUDE}planted.ryo");
    assert!(said.iter().all(|(_, at)| *at == place), "{said:?}");
}

#[test]
fn a_file_of_the_package_cannot_take_the_place_of_one_of_the_prelude() {
    let file = PreludeFile {
        path: "planted.ryo",
        text: "fn planted_in_the_prelude() -> int { 1 }\n",
    };
    let text = "fn own() -> int { nowhere }\n";
    let above = format!("{PRELUDE}planted.ryo");
    // The path from the root of this repository, the name that the file has
    // among the sources, and that name behind a directory.
    for path in ["std/prelude/planted.ryo", &above, &format!("sub/{above}")] {
        let own = [(path, text)];
        let with = planted(&own, &[file], PASSES);
        let without = planted(&own, &[], PASSES);
        assert_eq!(said(&with), said(&without), "{path}");
        assert_eq!(named(&with, "planted_in_the_prelude").len(), 1, "{path}");
    }
}

#[test]
fn a_package_file_that_is_no_text_is_reported() {
    let mut bad = package(&[("main.ryo", "fn own() {}\n")]);
    bad.insert("ryo.toml", [TOML.as_bytes(), b"# \xff\n"].concat());
    let checked = check(&bad).expect("the package can be read");
    let codes = checked.diagnostics.iter().map(|one| one.code());
    let codes: Vec<_> = codes.collect();
    assert!(codes.contains(&codes::SRC0001), "{codes:?}");
    assert!(checked.has_errors());
}

/// Says something about every function of the package whose name begins with
/// `planted`.
fn planted_pass(view: &View<'_>, found: &mut Vec<Diagnostic>) {
    for (id, def) in view.program.defs().iter() {
        let Some(name) = def.name else { continue };
        if view.program.types.text(name.symbol).starts_with("planted") && !view.unparsed(id) {
            found.push(Diagnostic::new(codes::CFG0009, def.span, "planted"));
        }
    }
}

#[test]
fn a_pass_runs_although_there_are_errors() {
    let main = (
        "main.ryo",
        "fn planted() -> int { 1 }\n\nfn other() -> int { nowhere() }\n",
    );
    let passes = [Pass::new("planted", planted_pass)];
    let checked = planted(&[main], &[], &passes);
    let messages: Vec<&str> = checked
        .diagnostics
        .iter()
        .map(|one| one.message())
        .collect();
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert_eq!(
        messages[0], "planted",
        "sorted by place, not by who said it"
    );
    assert!(messages[1].contains("nowhere"), "{messages:?}");
}

#[test]
fn a_pass_can_tell_what_did_not_parse() {
    let main = (
        "main.ryo",
        "fn planted_well() {}\n\nfn planted_badly() { let = }\n",
    );
    let passes = [Pass::new("planted", planted_pass)];
    let checked = planted(&[main], &[], &passes);
    let of_the_pass = checked
        .diagnostics
        .iter()
        .filter(|one| one.message() == "planted");
    assert_eq!(of_the_pass.count(), 1, "{:?}", checked.diagnostics);
    assert!(checked.diagnostics.len() > 1, "the parser says something");
}

#[test]
fn what_is_said_twice_is_reported_once() {
    let twice = Pass::new("planted", planted_pass);
    let main = ("main.ryo", "fn planted() {}\nfn planted_too() {}\n");
    let checked = planted(&[main], &[], &[twice, twice]);
    assert_eq!(checked.diagnostics.len(), 2, "{:?}", checked.diagnostics);
}

#[test]
fn the_mistakes_of_all_files_come_in_one_order() {
    let files = [
        ("b.ryo", "fn b( {}\n"),
        ("a.ryo", "fn a() -> int { nowhere }\n"),
        ("sub/c.ryo", "fn c() -> int { let }\n"),
    ];
    let mut bad: MemoryLayer = package(&files);
    bad.insert("ryo.toml", format!("{TOML}\n[nonsense]\n"));
    let checked = check(&bad).expect("the package can be read");
    let places: Vec<&str> = said(&checked).into_iter().map(|(_, place)| place).collect();
    let mut kinds = places.clone();
    kinds.dedup();
    assert_eq!(
        kinds,
        ["a.ryo", "b.ryo", "ryo.toml", "sub/c.ryo"],
        "{places:?}"
    );
    assert!(checked.config.is_none());
}

#[test]
fn without_a_package_file_there_is_no_package() {
    let files = [
        ("a.ryo", "fn planted() -> int { nowhere }\n"),
        ("other/ryo.toml", TOML),
        ("other/b.ryo", "fn b( {}\n"),
    ];
    let files: MemoryLayer = files.into_iter().collect();
    let passes = [Pass::new("planted", planted_pass)];
    let checked = checked_over(&files, &[], &passes).unwrap();
    let [one] = &checked.diagnostics[..] else {
        panic!("{:?}", checked.diagnostics);
    };
    assert_eq!(one.code(), codes::CFG0009);
    assert_eq!(one.rule(), "R-4.1-1");
    assert_eq!(checked.sources.file(one.span().file).name(), PACKAGE_FILE);
    assert_eq!(checked.files.files().count(), 0);
    assert_eq!(checked.stages(), RAN);
}

/// The stages that this version has.
const RAN: [Stage; 3] = [Stage::Syntax, Stage::Names, Stage::Types];

#[test]
fn a_result_says_which_stages_made_it() {
    let checked = check(&package(&[])).unwrap();
    assert!(!checked.has_errors(), "{:?}", checked.diagnostics);
    assert_eq!(checked.stages(), RAN);
    let missing: Vec<Stage> = checked.missing_stages().collect();
    let all = [checked.stages(), &missing].concat();
    assert_eq!(all, Stage::ALL);
}

#[test]
fn a_dependency_that_nobody_read_is_named() {
    let toml = format!("{TOML}\n[dependencies]\ncharts = {{ path = \"../charts\" }}\n");
    let main = (
        "main.ryo",
        "\
use charts.tides

type Port { ...tides.Quay, waves: map<tides.Wave, int>, last: tides.Wave.{ height } }

fn f() -> int { tides.now() }
",
    );
    let mut files = package(&[main]);
    files.insert("ryo.toml", toml);
    let checked = check(&files).unwrap();
    let rules: Vec<&str> = checked.diagnostics.iter().map(|one| one.rule()).collect();
    // Of the names behind it nothing is said: it was refused, for there is no
    // `ryo.lock`.
    assert_eq!(rules, ["R-25.5-2"]);
    let unread: Vec<&str> = checked.unread_dependencies().collect();
    assert_eq!(unread, ["charts"]);
}

#[test]
fn a_mistake_in_a_declared_type_is_reported_once() {
    let main = "type Boat { mast: str, crew: int, mast: str }\n\nfn f(boat: Boat) {}\n";
    let checked = planted(&[("main.ryo", main)], &[], PASSES);
    assert_eq!(said_of(&checked), [("R-5.4-5", "mast")]);
    let at = checked.diagnostics[0].span().range.start();
    assert_eq!(at as usize, main.rfind("mast").unwrap(), "the second one");
    assert!(checked.has_errors());
}

#[test]
fn a_mistake_in_a_type_of_a_body_is_reported_once() {
    let main = "fn f() {\n  let seen: map<json, int> = [:]\n}\n";
    let checked = planted(&[("main.ryo", main)], &[], PASSES);
    assert_eq!(said_of(&checked), [("R-5.3-2", "json")]);
}

#[test]
fn names_and_types_have_a_report_for_each_mistake() {
    // The name that is not there is a mistake of the second stage, the
    // condition that no text can have one of the third. Each is in the way of
    // the other's declaration, and neither is reported by both.
    let files = [
        ("a.ryo", "type Boat { berth: Quay, name: str(5..2) }\n"),
        (
            "b.ryo",
            "type Fleet { boats: [Boat](1..), at: map<Quay, Boat> }\n",
        ),
    ];
    let checked = planted(&files, &[], PASSES);
    assert_eq!(
        said(&checked),
        [
            ("R-4.4-2", "a.ryo"),
            ("R-5.5-T1-3", "a.ryo"),
            ("R-4.4-2", "b.ryo")
        ]
    );
}

#[test]
fn nothing_complains_about_what_a_broken_declaration_lacks() {
    // `Boat` has a mistake of the parser, `Buoy` a spread of nothing. What the
    // others miss in the two may be what was lost there.
    let main = "\
type Boat { name: str, mast int }
type Buoy { ...Light, depth: int }
type Small = Boat.{ name, deck }
type Hull { ...Boat, keel: int }
type Lamp = Buoy.{ depth, colour }
fn f(boat: Boat, small: Small, hull: Hull, lamp: Lamp) {}
";
    let checked = planted(&[("main.ryo", main)], &[], PASSES);
    let said = said_of(&checked);
    let (first, rest) = said.split_first().expect("the parser says something");
    assert_eq!(first.1, "int", "the parser misses a `:` before it");
    assert_eq!(rest, [("R-4.4-2", "Light")]);
}

#[test]
fn a_mistake_in_a_type_of_the_prelude_is_reported_at_its_place() {
    let file = PreludeFile {
        path: "text/planted.ryo",
        text: "type Planted { a: int, a: int }\n",
    };
    let own = ("main.ryo", "type Own { planted: int }\n");
    let checked = planted(&[own], &[file], PASSES);
    let place = format!("{PRELUDE}text/planted.ryo");
    assert_eq!(said(&checked), [("R-5.4-5", place.as_str())]);
}

#[test]
fn the_types_of_a_file_that_is_no_text_are_read() {
    let mut files = package(&[]);
    files.insert(
        "a.ryo",
        b"type Boat {\n  // \xff\n  a: int, a: int\n}\n".to_vec(),
    );
    let checked = check(&files).expect("the package can be read");
    assert_eq!(said(&checked), [("R-2.1-1", "a.ryo"), ("R-5.4-5", "a.ryo")]);
}

#[test]
fn empty_files_have_nothing_to_declare() {
    for files in [
        &[][..],
        &[("a.ryo", "")],
        &[("a.ryo", "\n"), ("b/c.ryo", "// Nothing.\n")],
    ] {
        let checked = planted(files, &[], PASSES);
        assert_eq!(said(&checked), []);
        assert_eq!(checked.stages(), RAN);
        assert_eq!(checked.answers.over_limit(&checked.program), None);
    }
}

#[test]
fn a_library_that_declares_a_wrong_type_is_no_fault_of_the_package() {
    let manifest = "prelude base\n\n/// A.\ntype A { a: Nope }\n";
    let library = Library::parse([("core/base.sig", manifest)]).expect("it can be read");
    let own = package(&[("main.ryo", "type Own { a: int, a: int }\n")]);
    // Without `ryo.toml` nothing of the package is read, and the library is.
    for package in [own, MemoryLayer::new()] {
        let error = check_with(&package, &library, &[], PASSES).expect_err("it is damaged");
        let CheckError::LibraryTypes(defect) = &error else {
            panic!("{error:?}");
        };
        let rules: Vec<&str> = defect.reports.iter().map(Diagnostic::rule).collect();
        assert_eq!(rules, ["R-5.1-P2"]);
        assert!(error.to_string().contains("library"), "{error}");
        assert!(error.to_string().contains("R-5.1-P2"), "{error}");
        assert!(std::error::Error::source(&error).is_some());
    }
}

/// Reports each declaration that lacks something.
fn incomplete_pass(view: &View<'_>, found: &mut Vec<Diagnostic>) {
    for (id, def) in view.program.defs().iter() {
        if view.answers.is_incomplete(id) {
            found.push(Diagnostic::new(codes::CFG0009, def.span, "incomplete"));
        }
    }
}

#[test]
fn a_pass_can_tell_what_lacks_something() {
    let main = "\
type Whole { a: int, a: str }
type Broken { a: int, ...Nothing }
type Unparsed { a int }
";
    let passes = [Pass::new("planted", incomplete_pass)];
    let checked = planted(&[("main.ryo", main)], &[], &passes);
    let of_the_pass = checked.diagnostics.iter();
    let of_the_pass = of_the_pass.filter(|one| one.message() == "incomplete");
    let places: Vec<u32> = of_the_pass.map(|one| one.span().range.start()).collect();
    let lines = ["type Broken", "type Unparsed"].map(|line| main.find(line).unwrap() as u32);
    assert_eq!(places, lines, "{:?}", checked.diagnostics);
}

fn id_of(checked: &Checked, name: &str) -> DefId {
    let types = &checked.program.types;
    let mut all = checked.program.defs().iter();
    let it = all.find(|(_, def)| def.name.is_some_and(|it| types.text(it.symbol) == name));
    it.expect("it is declared").0
}

#[test]
fn the_answers_about_types_stay_with_the_result() {
    let main = "\
type Boat { name: str, crew: int = 4 }

fn f(boat: Boat?) {
  let all: [Boat] = []
}
";
    let checked = planted(&[("main.ryo", main)], &[], PASSES);
    assert_eq!(said(&checked), []);
    let file = checked.sources.find("main.ryo").expect("it was read");
    let at = |text: &str| u32::try_from(main.find(text).expect("it is there")).unwrap();
    let boat = id_of(&checked, "Boat");
    let types = &checked.program.types;
    let is_boat = |ty| matches!(types.kind(ty), TyKind::Declared(def, _) if def == boat);
    // The outermost type begins at each place, in a header and in a body.
    let written = |text| checked.answers.written(file, at(text)).map(|one| one.ty.ty);
    let parameter = written("Boat?").expect("a type begins there");
    assert!(matches!(types.kind(parameter), TyKind::Nullable(ty) if is_boat(ty)));
    let local = written("[Boat]").expect("a type begins there");
    assert!(matches!(types.kind(local), TyKind::List(ty) if is_boat(ty)));
    assert_eq!(written("name: str"), None);
    let site = checked.answers.site(boat, at("4")).expect("a default");
    let field = types.kind(checked.answers.default_type(site).expect("it has a type"));
    assert_eq!(
        field,
        types.kind(written("int = 4").expect("a type begins there"))
    );
}

/// The value of a future that has nothing to wait for.
fn ready<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("it waits for something"),
    }
}

/// Two checks of a database, each of which finds something.
fn planted_checks() -> [DatabaseCheck<FakeDatabase>; 2] {
    fn finding(message: &str) -> Vec<Finding> {
        vec![Finding {
            place: Place::new("main.ryo", 0, 0),
            message: message.to_owned(),
            hints: Vec::new(),
        }]
    }
    fn first<'a>(_: Expected<'a>, _: &'a FakeDatabase) -> Findings<'a> {
        Box::pin(async { finding("first") })
    }
    fn second<'a>(_: Expected<'a>, _: &'a FakeDatabase) -> Findings<'a> {
        Box::pin(async { finding("second") })
    }
    [
        DatabaseCheck::new("one", first),
        DatabaseCheck::new("two", second),
    ]
}

#[test]
fn every_check_of_the_database_runs() {
    let database = FakeDatabase::new(Recording::new());
    let found = ready(run(&planted_checks(), Expected::default(), &database));
    let messages: Vec<&str> = found.iter().map(|one| one.message.as_str()).collect();
    assert_eq!(messages, ["first", "second"]);
    database.verify();
}

/// `ryo check --db` on a package on disk: how it ends, its output and its
/// errors. `ask` stands for the way to the database.
fn check_with_database(main: &str, json: bool, ask: Option<Ask<'_>>) -> (Exit, String, String) {
    let directory = tempfile::tempdir().expect("a temporary directory");
    for (path, text) in [("ryo.toml", TOML), ("main.ryo", main)] {
        std::fs::write(directory.path().join(path), text).expect("write a file");
    }
    let options = Options {
        json,
        database: true,
        ..Options::default()
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut console = Console {
        out: &mut out,
        err: &mut err,
        color: false,
    };
    let exit = run_with(directory.path(), &options, ask, &mut console);
    let text = |bytes| String::from_utf8(bytes).expect("UTF-8");
    (exit.expect("memory takes everything"), text(out), text(err))
}

const GOOD: &str = "fn own() -> int { 1 }\n";

#[test]
fn what_the_checks_of_the_database_find_refuses_the_package() {
    let ask = |checked: &Checked| {
        let database = FakeDatabase::new(Recording::new());
        let found = ready(run(&planted_checks(), Expected::default(), &database));
        let at = Span::empty(checked.outline.file, 0);
        let said = |one: Finding| Diagnostic::new(codes::CFG0009, at, one.message);
        Ok(found.into_iter().map(said).collect())
    };
    let (exit, out, err) = check_with_database(GOOD, false, Some(&ask));
    assert_eq!((exit, out.as_str()), (Exit::Refused, ""), "{err}");
    for part in ["first", "second", "2 errors"] {
        assert!(err.contains(part), "{part}: {err}");
    }
    assert!(!err.contains("was not done"), "{err}");
    let (exit, out, _) = check_with_database(GOOD, true, Some(&ask));
    assert_eq!(exit, Exit::Refused);
    assert!(out.contains("\"errors\":2"), "{out}");

    let agrees = |_: &Checked| Ok(Vec::new());
    let (exit, _, err) = check_with_database(GOOD, false, Some(&agrees));
    assert_eq!(exit, Exit::Good, "{err}");
}

#[test]
fn what_the_database_says_is_sorted_in_with_the_rest() {
    let first = "fn own() -> int { 1 }\n";
    let main = format!("{first}fn other() -> int {{ nowhere }}\nfn last() {{}}\n");
    let behind = u32::try_from(main.len()).expect("a small file");
    // The places are before and behind the error of the package, and one of the
    // two things is said twice.
    let ask = |checked: &Checked| {
        let file = checked.files.files().next().expect("main.ryo").file;
        let said = |at: u32, message: &str| {
            Diagnostic::new(codes::CFG0009, Span::empty(file, at), message)
        };
        Ok(vec![
            said(behind, "behind"),
            said(0, "before"),
            said(behind, "behind"),
        ])
    };
    let (exit, _, err) = check_with_database(&main, false, Some(&ask));
    assert_eq!(exit, Exit::Refused, "{err}");
    let errors = err.lines().filter(|line| line.starts_with("error["));
    let errors: Vec<&str> = errors.collect();
    let [before, own, last] = errors[..] else {
        panic!("{err}");
    };
    assert!(before.ends_with("before"), "{err}");
    assert!(own.contains("`nowhere`"), "{err}");
    assert!(last.ends_with("behind"), "{err}");
    let (_, out, _) = check_with_database(&main, true, Some(&ask));
    assert!(out.contains("\"errors\":3"), "{out}");
}

#[test]
fn a_database_that_was_not_asked_is_no_success() {
    let gone = |_: &Checked| Err("nobody answers".to_owned());
    let (exit, _, err) = check_with_database(GOOD, false, Some(&gone));
    assert_eq!(exit, Exit::Failed, "{err}");
    assert!(err.contains("`--db` was not done: nobody answers"), "{err}");
    // Without a way to a database it does not matter how many checks there are.
    let (exit, _, err) = check_with_database(GOOD, false, None);
    assert_eq!(exit, Exit::Failed, "{err}");
    assert!(err.contains("`--db` was not done"), "{err}");
}
