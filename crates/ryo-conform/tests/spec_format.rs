//! The case format, as `conformance/README.md` documents it: every key and
//! action it documents is accepted, and every malformed, misplaced or
//! unknown one is refused when the case is loaded, with an error that names
//! the case and the offending key or value.
//!
//! Written from the README and the level-4 brief ("an expectation naming an
//! unknown rule id is an error"), not from the loader.

mod support;

use ryo_conform::case::model::{
    Accept, CallExpect, CaseBody, OutputExpect, Reject, TestExpect, TestsExpect, Vectors,
};
use ryo_conform::case::{
    DEFAULT_MANIFEST, DEFAULT_MANIFEST_DATABASE, Input, Instant, Kind, Mode, ModeSet, Need,
    Program, Suite,
};
use support::{Cases, ONE_ID, load_one, readme, registry};

type Files<'a> = &'a [(&'a str, &'a [u8])];

const ACCEPT: &str = "kind = \"accept\"\nrules = [\"R-29.6-1\"]\n";
const REJECT_HEAD: &str = "kind = \"reject\"\nrules = [\"R-2.1-1\"]\n";
const REJECT_EXPECT: &str = "\n[expect]\nrejected_by = [\"R-2.1-1\"]\n";
const VECTORS: &str = "kind = \"vectors\"\nrules = [\"R-26.4-T1-8\"]\n";
const SCRIPT: &str = "kind = \"script\"\nrules = [\"R-1.3-2\"]\n";
const SCRIPT_DB: &str = "kind = \"script\"\nrules = [\"R-1.3-3\"]\nneeds = [\"database\"]\n";
/// A step that captures `id`, for cases that use the variable later.
const CAPTURE_ID: &str =
    "\n[[step]]\nrequest = { target = \"/a\" }\nexpect = { body = { text = \"{{?id}}\" } }\n";

/// Loads every row and returns a line for each row that was refused.
fn refused_rows(rows: &[(&str, String, Files)]) -> Vec<String> {
    let mut bad = Vec::new();
    for (name, toml, files) in rows {
        if let Err(e) = load_one(toml, files) {
            bad.push(format!("{name}: refused: {}", e.message));
        }
    }
    bad
}

/// Loads every row and returns a line for each row that loaded, or whose
/// error does not name the case or any of the needles (case-insensitive).
fn accepted_rows(rows: &[(&str, String, Files, &[&str])]) -> Vec<String> {
    let mut bad = Vec::new();
    for (name, toml, files, needles) in rows {
        match load_one(toml, files) {
            Ok(_) => bad.push(format!("{name}: loaded, but must be refused")),
            Err(e) => {
                let msg = e.message.to_lowercase();
                if e.case != ONE_ID {
                    bad.push(format!("{name}: the error names case `{}`", e.case));
                }
                if !needles.iter().any(|n| msg.contains(&n.to_lowercase())) {
                    bad.push(format!(
                        "{name}: the error does not name any of {needles:?}: {}",
                        e.message
                    ));
                }
            }
        }
    }
    bad
}

fn assert_none(what: &str, bad: &[String]) {
    assert!(bad.is_empty(), "{what}:\n  {}", bad.join("\n  "));
}

fn reject(extra_top: &str) -> String {
    format!("{REJECT_HEAD}{extra_top}{REJECT_EXPECT}")
}

// ───────────────────────────── top level ─────────────────────────────

#[test]
fn every_documented_top_level_key_is_accepted_and_read() {
    let rows: Vec<(&str, String, Files)> = vec![
        ("minimal reject", reject(""), &[]),
        ("format = 1", reject("format = 1\n"), &[]),
        ("title", reject("title = \"one line\"\n"), &[]),
        ("issues", reject("issues = [\"SF-13\", \"SF-01\"]\n"), &[]),
        ("needs database", reject("needs = [\"database\"]\n"), &[]),
        ("accept with no expectation", ACCEPT.to_owned(), &[]),
        (
            "every mode named",
            format!(
                "{ACCEPT}modes = [\"vm\", \"vm-shadow\", \"jit\", \"built\"]\n[expect]\ntests = \"pass\"\n"
            ),
            &[],
        ),
    ];
    assert_none("documented keys refused", &refused_rows(&rows));

    let case = load_one(
        "kind = \"reject\"\nformat = 1\ntitle = \"a title\"\nissues = [\"SF-13\"]\nneeds = [\"database\"]\nrules = [\"R-2.1-1\", \"R-1.4-P1\"]\n\n[expect]\nrejected_by = [\"R-2.1-1\"]\n",
        &[],
    )
    .expect("loads");
    assert_eq!(case.id, ONE_ID);
    assert_eq!(case.kind(), Kind::Reject);
    assert_eq!(case.title.as_deref(), Some("a title"));
    assert_eq!(
        case.rules,
        ["R-2.1-1", "R-1.4-P1"],
        "rules keep their order"
    );
    assert_eq!(case.issues, ["SF-13"]);
    assert_eq!(case.needs, [Need::Database]);
    assert!(case.needs(Need::Database));
    assert!(!case.executes(), "a reject case only checks");
}

#[test]
fn modes_are_the_four_names_and_default_to_all_four() {
    for (name, mode) in [
        ("vm", Mode::Vm),
        ("vm-shadow", Mode::VmShadow),
        ("jit", Mode::Jit),
        ("built", Mode::Built),
    ] {
        assert_eq!(mode.name(), name);
        assert_eq!(name.parse::<Mode>(), Ok(mode));
        let case = load_one(
            &format!("{ACCEPT}modes = [\"{name}\"]\n[expect]\ntests = \"pass\"\n"),
            &[],
        )
        .unwrap_or_else(|e| panic!("mode {name}: {}", e.message));
        assert_eq!(case.modes, ModeSet::of(&[mode]), "{name}");
    }
    assert_eq!(
        Mode::ALL,
        [Mode::Vm, Mode::VmShadow, Mode::Jit, Mode::Built],
        "report order"
    );
    let case = load_one(&format!("{ACCEPT}[expect]\ntests = \"pass\"\n"), &[]).expect("loads");
    assert_eq!(case.modes, ModeSet::ALL, "default: all four");
    assert!(case.executes(), "an accept case with tests executes");
    assert!("native".parse::<Mode>().is_err());
    assert_eq!(Need::Database.name(), "database");
}

#[test]
fn each_kind_loads_with_its_minimal_body() {
    let rows: Vec<(&str, String, Files)> = vec![
        ("accept", ACCEPT.to_owned(), &[]),
        ("reject", reject(""), &[]),
        (
            "vectors",
            format!("{VECTORS}\n[[vector]]\nname = \"v\"\ncall = \"f\"\nreturns_nothing = true\n"),
            &[],
        ),
        (
            "script",
            format!("{SCRIPT}\n[[step]]\nrequest = {{ target = \"/\" }}\n"),
            &[],
        ),
    ];
    assert_none("minimal cases refused", &refused_rows(&rows));
    let kinds: Vec<Kind> = rows
        .iter()
        .map(|(_, t, f)| load_one(t, f).expect("loads").kind())
        .collect();
    assert_eq!(
        kinds,
        [Kind::Accept, Kind::Reject, Kind::Vectors, Kind::Script]
    );
    assert_eq!(
        [Kind::Accept, Kind::Reject, Kind::Vectors, Kind::Script].map(Kind::name),
        ["accept", "reject", "vectors", "script"]
    );
}

#[test]
fn malformed_or_unknown_top_level_keys_are_refused() {
    let rows: Vec<(&str, String, Files, &[&str])> = vec![
        (
            "kind missing",
            "rules = [\"R-2.1-1\"]\n[expect]\nrejected_by = [\"R-2.1-1\"]\n".into(),
            &[],
            &["kind"],
        ),
        (
            "unknown kind",
            reject("").replace("\"reject\"", "\"refuse\""),
            &[],
            &["refuse"],
        ),
        ("format 2", reject("format = 2\n"), &[], &["format"]),
        (
            "format as text",
            reject("format = \"1\"\n"),
            &[],
            &["format"],
        ),
        (
            "rules missing",
            "kind = \"reject\"\n[expect]\nrejected_by = [\"R-2.1-1\"]\n".into(),
            &[],
            &["rules"],
        ),
        (
            "rules empty",
            reject("").replace("rules = [\"R-2.1-1\"]", "rules = []"),
            &[],
            &["rules"],
        ),
        (
            "rules not a list",
            reject("").replace("rules = [\"R-2.1-1\"]", "rules = \"R-2.1-1\""),
            &[],
            &["rules"],
        ),
        (
            "rule not in the registry",
            reject("").replace("rules = [\"R-2.1-1\"]", "rules = [\"R-2.1-99\"]"),
            &[],
            &["R-2.1-99"],
        ),
        (
            "not a rule identifier",
            reject("").replace("rules = [\"R-2.1-1\"]", "rules = [\"two point one\"]"),
            &[],
            &["two point one"],
        ),
        (
            "rule named twice",
            reject("").replace(
                "rules = [\"R-2.1-1\"]",
                "rules = [\"R-2.1-1\", \"R-2.1-1\"]",
            ),
            &[],
            &["R-2.1-1"],
        ),
        (
            "issue without dash",
            reject("issues = [\"SF13\"]\n"),
            &[],
            &["SF13"],
        ),
        (
            "issue in lower case",
            reject("issues = [\"sf-13\"]\n"),
            &[],
            &["sf-13"],
        ),
        (
            "issue of another kind",
            reject("issues = [\"T-CF-01\"]\n"),
            &[],
            &["T-CF-01"],
        ),
        (
            "unknown mode",
            format!("{ACCEPT}modes = [\"native\"]\n[expect]\ntests = \"pass\"\n"),
            &[],
            &["native"],
        ),
        (
            "modes on a reject case (it does not execute)",
            reject("modes = [\"vm\"]\n"),
            &[],
            &["modes"],
        ),
        (
            "modes on an accept case without tests",
            format!("{ACCEPT}modes = [\"vm\"]\n"),
            &[],
            &["modes"],
        ),
        (
            "unknown need",
            reject("needs = [\"redis\"]\n"),
            &[],
            &["redis"],
        ),
        (
            "misspelt key",
            reject("").replace("rules =", "rule =") + "rules = [\"R-2.1-1\"]\n",
            &[],
            &["rule"],
        ),
        ("unknown key", reject("timeout = 5\n"), &[], &["timeout"]),
        (
            "unknown table",
            format!("{}\n[expects]\nx = 1\n", reject("")),
            &[],
            &["expects"],
        ),
        (
            "[[step]] in a reject case",
            format!("{}\n[[step]]\nrun_jobs = true\n", reject("")),
            &[],
            &["step"],
        ),
        (
            "[[vector]] in an accept case",
            format!("{ACCEPT}\n[[vector]]\nname = \"v\"\ncall = \"f\"\nreturns_nothing = true\n"),
            &[],
            &["vector"],
        ),
        (
            "[vectors] in a script case",
            format!(
                "{SCRIPT}\n[vectors]\nsubject = \"f\"\n\n[[step]]\nrequest = {{ target = \"/\" }}\n"
            ),
            &[],
            &["vectors"],
        ),
        (
            "not TOML",
            "kind = = \"accept\"".into(),
            &[],
            &["toml", "case.toml", "expected", "invalid"],
        ),
    ];
    assert_none(
        "malformed top-level keys not refused clearly",
        &accepted_rows(&rows),
    );
}

#[test]
fn an_empty_modes_list_is_refused() {
    // Inferred from the README ("default: all four"; only the four names are
    // modes): a case that runs in no mode could never pass or fail, yet would
    // count its rules as covered.
    let rows: Vec<(&str, String, Files, &[&str])> = vec![(
        "modes = []",
        format!("{ACCEPT}modes = []\n[expect]\ntests = \"pass\"\n"),
        &[],
        &["modes"],
    )];
    assert_none("empty modes accepted", &accepted_rows(&rows));
}

// ───────────────────────────── [setup] ─────────────────────────────

#[test]
fn setup_keys_are_accepted_and_read() {
    let script = |setup: &str| format!("{SCRIPT}\n[setup]\n{setup}\n[[step]]\nrun_jobs = true\n");
    let case = load_one(&script(""), &[]).expect("loads");
    assert_eq!(case.setup.clock, Instant::DEFAULT_CLOCK);
    assert_eq!(
        Some(Instant::DEFAULT_CLOCK),
        Instant::from_civil(2026, 1, 1, 0, 0, 0, 0),
        "the default clock is 2026-01-01T00:00:00Z"
    );

    let case = load_one(&script("clock = 2026-03-01T09:00:00Z"), &[]).expect("loads");
    assert_eq!(
        Some(case.setup.clock),
        Instant::from_civil(2026, 3, 1, 9, 0, 0, 0)
    );
    let case = load_one(&script("clock = 2026-03-01T10:00:00+01:00"), &[]).expect("loads");
    assert_eq!(
        Some(case.setup.clock),
        Instant::from_civil(2026, 3, 1, 9, 0, 0, 0),
        "an offset date-time is read as the instant it names"
    );
    let case = load_one(&script("clock = 2026-03-01T09:00:00.123456Z"), &[]).expect("loads");
    assert_eq!(
        Some(case.setup.clock),
        Instant::from_civil(2026, 3, 1, 9, 0, 0, 123_456),
        "microseconds are kept"
    );

    let case = load_one(
        &script("env = { ZED = \"z\", API_KEY = \"test-key\" }"),
        &[],
    )
    .expect("loads");
    assert_eq!(
        case.setup.env,
        [
            ("API_KEY".to_owned(), "test-key".to_owned()),
            ("ZED".to_owned(), "z".to_owned())
        ]
    );

    let rows: Vec<(&str, String, Files)> = vec![
        (
            "start_fails",
            format!("{SCRIPT}\n[setup]\nstart_fails = true\n"),
            &[],
        ),
        (
            "setup on an accept case with tests",
            format!(
                "{ACCEPT}\n[setup]\nclock = 2026-03-01T09:00:00Z\n\n[expect]\ntests = \"pass\"\n"
            ),
            &[],
        ),
        (
            "setup on a vectors case",
            format!(
                "{VECTORS}\n[setup]\nenv = {{ A = \"b\" }}\n\n[[vector]]\nname = \"v\"\ncall = \"f\"\nreturns_nothing = true\n"
            ),
            &[],
        ),
    ];
    assert_none("documented [setup] refused", &refused_rows(&rows));
}

#[test]
fn malformed_or_misplaced_setup_keys_are_refused() {
    let script = |setup: &str| format!("{SCRIPT}\n[setup]\n{setup}\n[[step]]\nrun_jobs = true\n");
    let rows: Vec<(&str, String, Files, &[&str])> = vec![
        (
            "clock without offset",
            script("clock = 2026-03-01T09:00:00"),
            &[],
            &["clock"],
        ),
        (
            "clock a date only",
            script("clock = 2026-03-01"),
            &[],
            &["clock"],
        ),
        (
            "clock finer than a microsecond",
            script("clock = 2026-03-01T09:00:00.1234567Z"),
            &[],
            &["clock"],
        ),
        (
            "clock as text",
            script("clock = \"2026-03-01T09:00:00Z\""),
            &[],
            &["clock"],
        ),
        (
            "env value not a string",
            script("env = { A = 1 }"),
            &[],
            &["A", "env"],
        ),
        (
            "DATABASE_URL belongs to the driver",
            script("env = { DATABASE_URL = \"postgres://x\" }"),
            &[],
            &["DATABASE_URL"],
        ),
        ("unknown setup key", script("seed = 7"), &[], &["seed"]),
        (
            "start_fails with steps",
            script("start_fails = true"),
            &[],
            &["start_fails", "step"],
        ),
        (
            "start_fails on an accept case",
            format!("{ACCEPT}\n[setup]\nstart_fails = true\n\n[expect]\ntests = \"pass\"\n"),
            &[],
            &["start_fails"],
        ),
        (
            "setup on a reject case",
            format!("{REJECT_HEAD}\n[setup]\nclock = 2026-03-01T09:00:00Z\n{REJECT_EXPECT}"),
            &[],
            &["setup"],
        ),
        (
            "setup on an accept case without tests",
            format!("{ACCEPT}\n[setup]\nclock = 2026-03-01T09:00:00Z\n"),
            &[],
            &["setup"],
        ),
    ];
    assert_none(
        "malformed [setup] not refused clearly",
        &accepted_rows(&rows),
    );
}

// ───────────────────────────── accept and reject ─────────────────────────────

#[test]
fn accept_expectations_are_accepted_and_read() {
    let surface: Files = &[("expect/ryo.surface", b"route GET /\n")];
    let rows: Vec<(&str, String, Files)> = vec![
        (
            "warnings = []",
            format!("{ACCEPT}[expect]\nwarnings = []\n"),
            &[],
        ),
        (
            "warnings named",
            format!("{ACCEPT}[expect]\nwarnings = [\"R-2.1-1\"]\n"),
            &[],
        ),
        (
            "surface",
            format!("{ACCEPT}[expect]\nsurface = \"expect/ryo.surface\"\n"),
            surface,
        ),
        (
            "tests = pass",
            format!("{ACCEPT}[expect]\ntests = \"pass\"\n"),
            &[],
        ),
        (
            "every test outcome form",
            format!(
                "{ACCEPT}[expect.tests]\n\"a\" = \"pass\"\n\"b\" = \"fail\"\n\"c\" = \"expectation\"\n\"d\" = {{ throws = \"NotFound\" }}\n\"e\" = {{ fault = \"overflow\" }}\n"
            ),
            &[],
        ),
    ];
    assert_none("documented accept keys refused", &refused_rows(&rows));

    let case = load_one(
        &format!(
            "{ACCEPT}[expect]\nwarnings = []\nsurface = \"expect/ryo.surface\"\n\n[expect.tests]\n\"a\" = \"pass\"\n\"b\" = \"fail\"\n\"c\" = \"expectation\"\n\"d\" = {{ throws = \"NotFound\" }}\n\"e\" = {{ fault = \"overflow\" }}\n"
        ),
        surface,
    )
    .expect("loads");
    let CaseBody::Accept(Accept {
        warnings,
        surface,
        tests,
        ..
    }) = &case.body
    else {
        panic!("an accept body");
    };
    assert_eq!(warnings.as_deref(), Some(&[][..]));
    assert_eq!(surface.as_deref(), Some(&b"route GET /\n"[..]));
    let Some(TestsExpect::Each(each)) = tests else {
        panic!("a table of tests: {tests:?}");
    };
    let got: Vec<(&str, &TestExpect)> = each.iter().map(|(k, v)| (k.as_str(), v)).collect();
    assert_eq!(
        got,
        [
            ("a", &TestExpect::Pass),
            ("b", &TestExpect::Fail),
            ("c", &TestExpect::Expectation),
            ("d", &TestExpect::Throws("NotFound".into())),
            ("e", &TestExpect::Fault("overflow".into())),
        ]
    );
    let case = load_one(&format!("{ACCEPT}[expect]\ntests = \"pass\"\n"), &[]).expect("loads");
    let CaseBody::Accept(a) = &case.body else {
        panic!("accept");
    };
    assert_eq!(a.tests, Some(TestsExpect::AllPass));
}

#[test]
fn malformed_accept_expectations_are_refused() {
    let rows: Vec<(&str, String, Files, &[&str])> = vec![
        (
            "tests = passed",
            format!("{ACCEPT}[expect]\ntests = \"passed\"\n"),
            &[],
            &["passed", "tests"],
        ),
        (
            "tests = true",
            format!("{ACCEPT}[expect]\ntests = true\n"),
            &[],
            &["tests"],
        ),
        (
            "unknown test outcome",
            format!("{ACCEPT}[expect.tests]\n\"a\" = \"skip\"\n"),
            &[],
            &["skip"],
        ),
        (
            "test outcome with two keys",
            format!("{ACCEPT}[expect.tests]\n\"a\" = {{ throws = \"A\", fault = \"b\" }}\n"),
            &[],
            &["\"a\"", "throws", "fault"],
        ),
        (
            "surface file missing",
            format!("{ACCEPT}[expect]\nsurface = \"expect/missing.surface\"\n"),
            &[],
            &["missing.surface"],
        ),
        (
            "surface outside the case",
            format!("{ACCEPT}[expect]\nsurface = \"../outside\"\n"),
            &[],
            &["../outside"],
        ),
        (
            "surface by absolute path",
            format!("{ACCEPT}[expect]\nsurface = \"/etc/hosts\"\n"),
            &[],
            &["/etc/hosts"],
        ),
        (
            "warning rule not in the registry",
            format!("{ACCEPT}[expect]\nwarnings = [\"R-2.1-77\"]\n"),
            &[],
            &["R-2.1-77"],
        ),
        (
            "rejected_by in an accept case",
            format!("{ACCEPT}[expect]\nrejected_by = [\"R-2.1-1\"]\n"),
            &[],
            &["rejected_by"],
        ),
        (
            "unknown expect key",
            format!("{ACCEPT}[expect]\noutput = \"hello\"\n"),
            &[],
            &["output"],
        ),
    ];
    assert_none(
        "malformed accept keys not refused clearly",
        &accepted_rows(&rows),
    );
}

#[test]
fn reject_expectations_are_accepted_and_read() {
    let case = load_one(
        &format!(
            "{REJECT_HEAD}\n[expect]\nrejected_by = [\"R-2.1-1\", \"R-1.4-P1\"]\nwarnings = []\n"
        ),
        &[],
    )
    .expect("a rejected_by may name rules beyond those tested");
    let CaseBody::Reject(Reject {
        rejected_by,
        warnings,
        ..
    }) = &case.body
    else {
        panic!("a reject body");
    };
    let mut sorted = rejected_by.clone();
    sorted.sort();
    assert_eq!(sorted, ["R-1.4-P1", "R-2.1-1"]);
    assert_eq!(warnings.as_deref(), Some(&[][..]));
}

#[test]
fn malformed_reject_expectations_are_refused() {
    let rows: Vec<(&str, String, Files, &[&str])> = vec![
        (
            "no [expect]",
            REJECT_HEAD.to_owned(),
            &[],
            &["rejected_by", "expect"],
        ),
        (
            "rejected_by missing",
            format!("{REJECT_HEAD}\n[expect]\nwarnings = []\n"),
            &[],
            &["rejected_by"],
        ),
        (
            "rejected_by empty (a reject case is rejected by something)",
            format!("{REJECT_HEAD}\n[expect]\nrejected_by = []\n"),
            &[],
            &["rejected_by"],
        ),
        (
            "rejected_by names a rule not in the registry",
            format!("{REJECT_HEAD}\n[expect]\nrejected_by = [\"R-2.1-1\", \"R-404.1-1\"]\n"),
            &[],
            &["R-404.1-1"],
        ),
        (
            "warnings name a rule not in the registry",
            format!(
                "{REJECT_HEAD}\n[expect]\nrejected_by = [\"R-2.1-1\"]\nwarnings = [\"R-9.9-9\"]\n"
            ),
            &[],
            &["R-9.9-9"],
        ),
        (
            "tests in a reject case",
            format!("{REJECT_HEAD}\n[expect]\nrejected_by = [\"R-2.1-1\"]\ntests = \"pass\"\n"),
            &[],
            &["tests"],
        ),
        (
            "surface in a reject case",
            format!("{REJECT_HEAD}\n[expect]\nrejected_by = [\"R-2.1-1\"]\nsurface = \"s\"\n"),
            &[("s", b"x")],
            &["surface"],
        ),
        (
            "a code instead of a rule",
            format!("{REJECT_HEAD}\n[expect]\nrejected_by = [\"SRC0001\"]\n"),
            &[],
            &["SRC0001"],
        ),
    ];
    assert_none(
        "malformed reject keys not refused clearly",
        &accepted_rows(&rows),
    );
}

// ───────────────────────────── vectors ─────────────────────────────

fn vector(body: &str) -> String {
    format!("{VECTORS}\n[[vector]]\nname = \"v1\"\ncall = \"f\"\n{body}\n")
}

#[test]
fn every_documented_vector_form_is_accepted_and_read() {
    let files: Files = &[
        ("in/text.txt", "héllo".as_bytes()),
        ("in/raw.bin", b"\x00\xff"),
        ("expect/v.json", b"{\"a\":1}"),
        ("expect/v.html", b"<p>hi</p>"),
        ("expect/v.bin", b"\x01\x02"),
    ];
    let rows: Vec<(&str, String, Files)> = vec![
        (
            "input text",
            vector("input = { text = \"x\" }\nreturns_nothing = true"),
            &[],
        ),
        (
            "input hex",
            vector("input = { hex = \"68 69\\n0a\" }\nreturns_nothing = true"),
            &[],
        ),
        (
            "input text_file",
            vector("input = { text_file = \"in/text.txt\" }\nreturns_nothing = true"),
            files,
        ),
        (
            "input bytes_file",
            vector("input = { bytes_file = \"in/raw.bin\" }\nreturns_nothing = true"),
            files,
        ),
        ("returns json", vector("returns = { json = '\"x\"' }"), &[]),
        (
            "returns json_file",
            vector("returns = { json_file = \"expect/v.json\" }"),
            files,
        ),
        (
            "returns html",
            vector("returns = { html = \"<p>hi</p>\" }"),
            &[],
        ),
        (
            "returns html_file",
            vector("returns = { html_file = \"expect/v.html\" }"),
            files,
        ),
        ("returns hex", vector("returns = { hex = \"0102\" }"), &[]),
        (
            "returns bytes_file",
            vector("returns = { bytes_file = \"expect/v.bin\" }"),
            files,
        ),
        ("returns_nothing", vector("returns_nothing = true"), &[]),
        ("throws", vector("throws = \"BadRequest\""), &[]),
        (
            "throws with error",
            vector(
                "throws = \"BadRequest\"\nerror = { json = '{\"type\":\"urn:ryo:error:bad_request\",\"title\":\"bad request\",\"status\":400}' }",
            ),
            &[],
        ),
        ("faults", vector("faults = \"overflow\""), &[]),
        ("agrees_with", vector("agrees_with = \"g\""), &[]),
        (
            "subject as the default call",
            format!(
                "{VECTORS}\n[vectors]\nsubject = \"slug_of\"\n\n[[vector]]\nname = \"a\"\ninput = {{ text = \"x\" }}\nreturns_nothing = true\n"
            ),
            &[],
        ),
        (
            "a function of a module",
            format!(
                "{VECTORS}\n[[vector]]\nname = \"a\"\ncall = \"billing.total\"\nreturns_nothing = true\n"
            ),
            &[],
        ),
    ];
    assert_none("documented vector forms refused", &refused_rows(&rows));

    let case = load_one(
        &format!(
            "{VECTORS}\n[vectors]\nsubject = \"s\"\n\n[[vector]]\nname = \"t\"\ninput = {{ text = \"x\" }}\nreturns = {{ json = '\"x\"' }}\n\n[[vector]]\nname = \"h\"\ninput = {{ hex = \"68 69\\n0a\" }}\nreturns = {{ hex = \"0102\" }}\n\n[[vector]]\nname = \"tf\"\ncall = \"other\"\ninput = {{ text_file = \"in/text.txt\" }}\nreturns = {{ html_file = \"expect/v.html\" }}\n\n[[vector]]\nname = \"bf\"\ninput = {{ bytes_file = \"in/raw.bin\" }}\nthrows = \"E\"\n\n[[vector]]\nname = \"none\"\nfaults = \"overflow\"\n"
        ),
        files,
    )
    .expect("loads");
    let CaseBody::Vectors(Vectors { vectors, .. }) = &case.body else {
        panic!("vectors");
    };
    let summary: Vec<(&str, &str, Option<&Input>)> = vectors
        .iter()
        .map(|v| (v.name.as_str(), v.call.as_str(), v.input.as_ref()))
        .collect();
    assert_eq!(
        summary,
        [
            ("t", "s", Some(&Input::Text("x".into()))),
            ("h", "s", Some(&Input::Bytes(b"hi\n".to_vec()))),
            ("tf", "other", Some(&Input::Text("héllo".into()))),
            ("bf", "s", Some(&Input::Bytes(vec![0x00, 0xff]))),
            ("none", "s", None),
        ],
        "vectors keep their order; subject is the default call; inputs are read"
    );
    assert!(matches!(
        &vectors[1].expect,
        CallExpect::Returns(OutputExpect::Bytes(b)) if b == &[1, 2]
    ));
    assert!(matches!(&vectors[3].expect, CallExpect::Throws { name, error: None } if name == "E"));
    assert!(matches!(&vectors[4].expect, CallExpect::Faults(f) if f == "overflow"));
}

#[test]
fn malformed_vectors_are_refused() {
    let rows: Vec<(&str, String, Files, &[&str])> = vec![
        (
            "no outcome",
            vector("input = { text = \"x\" }"),
            &[],
            &["v1", "outcome"],
        ),
        (
            "two outcomes",
            vector("returns_nothing = true\nthrows = \"E\""),
            &[],
            &["v1", "outcome", "throws"],
        ),
        (
            "neither call nor subject",
            format!("{VECTORS}\n[[vector]]\nname = \"v1\"\nreturns_nothing = true\n"),
            &[],
            &["call", "subject"],
        ),
        (
            "input with two keys",
            vector("input = { text = \"x\", hex = \"00\" }\nreturns_nothing = true"),
            &[],
            &["input"],
        ),
        (
            "input as json (not an input form)",
            vector("input = { json = \"1\" }\nreturns_nothing = true"),
            &[],
            &["json", "input"],
        ),
        (
            "invalid hex",
            vector("input = { hex = \"zz\" }\nreturns_nothing = true"),
            &[],
            &["hex"],
        ),
        (
            "odd hex",
            vector("input = { hex = \"abc\" }\nreturns_nothing = true"),
            &[],
            &["hex"],
        ),
        (
            "error without throws",
            vector("returns_nothing = true\nerror = { json = \"{}\" }"),
            &[],
            &["error"],
        ),
        (
            "unknown payload key",
            vector("returns = { yaml = \"x\" }"),
            &[],
            &["yaml"],
        ),
        (
            "unknown vector key",
            vector("returns_nothing = true\ntimeout = 3"),
            &[],
            &["timeout"],
        ),
        (
            "unknown [vectors] key",
            format!(
                "{VECTORS}\n[vectors]\ndefault = \"f\"\n\n[[vector]]\nname = \"v1\"\ncall = \"f\"\nreturns_nothing = true\n"
            ),
            &[],
            &["default"],
        ),
        ("no vector at all", VECTORS.to_owned(), &[], &["vector"]),
        (
            "two vectors of one name",
            format!(
                "{}\n[[vector]]\nname = \"v1\"\ncall = \"f\"\nreturns_nothing = true\n",
                vector("returns_nothing = true")
            ),
            &[],
            &["v1"],
        ),
        (
            "input file missing",
            vector("input = { text_file = \"in/none.txt\" }\nreturns_nothing = true"),
            &[],
            &["in/none.txt"],
        ),
        (
            "input file outside the case",
            vector("input = { bytes_file = \"../x.bin\" }\nreturns_nothing = true"),
            &[],
            &["../x.bin"],
        ),
    ];
    assert_none(
        "malformed vectors not refused clearly",
        &accepted_rows(&rows),
    );
}

// ───────────────────────────── script: requests and responses ─────────────────────────────

fn step(body: &str) -> String {
    format!("{SCRIPT}\n[[step]]\n{body}\n")
}

#[test]
fn every_documented_request_and_response_key_is_accepted() {
    let files: Files = &[
        ("send/body.txt", b"hello"),
        ("send/body.json", b"{\"a\":1}"),
        ("send/body.html", b"<p>x</p>"),
        ("send/body.bin", b"\x00"),
        ("expect/page.html", b"<p>page</p>"),
    ];
    let rows: Vec<(&str, String, Files)> = vec![
        (
            "every request key",
            step(
                "request = { method = \"POST\", target = \"/a?b=c\", headers = [[\"accept\", \"text/html\"]], body = { json = '{\"a\":1}' }, version = \"1.1\", label = \"first\" }",
            ),
            &[],
        ),
        (
            "version 2",
            step("request = { target = \"/\", version = \"2\" }"),
            &[],
        ),
        (
            "body text",
            step("request = { method = \"POST\", target = \"/\", body = { text = \"hi\" } }"),
            &[],
        ),
        (
            "body hex",
            step("request = { method = \"POST\", target = \"/\", body = { hex = \"00 ff\" } }"),
            &[],
        ),
        (
            "body form",
            step(
                "request = { method = \"POST\", target = \"/\", body = { form = [[\"q\", \"a b\"], [\"r\", \"&\"]] } }",
            ),
            &[],
        ),
        (
            "body text_file",
            step(
                "request = { method = \"POST\", target = \"/\", body = { text_file = \"send/body.txt\" } }",
            ),
            files,
        ),
        (
            "body json_file",
            step(
                "request = { method = \"POST\", target = \"/\", body = { json_file = \"send/body.json\" } }",
            ),
            files,
        ),
        (
            "body bytes_file",
            step(
                "request = { method = \"POST\", target = \"/\", body = { bytes_file = \"send/body.bin\" } }",
            ),
            files,
        ),
        (
            "expect status, headers, body",
            step(
                "request = { target = \"/\" }\nexpect = { status = 200, headers = [[\"content-type\", \"text/html; charset=utf-8\"]], body = { html_file = \"expect/page.html\" } }",
            ),
            files,
        ),
        (
            "headers_include and headers_absent",
            step(
                "request = { target = \"/\" }\nexpect = { headers_include = [[\"content-type\", \"text/{{*}}\"]], headers_absent = [\"set-cookie\"] }",
            ),
            &[],
        ),
        (
            "etag with a hole",
            step(
                "request = { target = \"/\" }\nexpect = { headers_include = [[\"etag\", \"\\\"{{*}}\\\"\"]] }",
            ),
            &[],
        ),
        (
            "problem instance",
            step(
                "request = { target = \"/missing\" }\nexpect = { status = 404, body = { json = '{\"type\":\"urn:ryo:error:not_found\",\"instance\":\"urn:ryo:request:{{*}}\"}' } }",
            ),
            &[],
        ),
        (
            "every body payload in an expectation",
            format!(
                "{SCRIPT}\n[[step]]\nrequest = {{ target = \"/1\" }}\nexpect = {{ body = {{ text = \"a\" }} }}\n\n[[step]]\nrequest = {{ target = \"/2\" }}\nexpect = {{ body = {{ hex = \"00\" }} }}\n\n[[step]]\nrequest = {{ target = \"/3\" }}\nexpect = {{ body = {{ json_file = \"send/body.json\" }} }}\n\n[[step]]\nrequest = {{ target = \"/4\" }}\nexpect = {{ body = {{ bytes_file = \"send/body.bin\" }} }}\n\n[[step]]\nrequest = {{ target = \"/5\" }}\nexpect = {{ body = {{ text_file = \"send/body.txt\" }} }}\n"
            ),
            files,
        ),
    ];
    assert_none(
        "documented request/response keys refused",
        &refused_rows(&rows),
    );
}

/// The README's payload table lists `html` and `html_file` without limiting
/// them to expectations, and says request bodies are payloads; so a request
/// may send markup.
#[test]
fn a_request_body_may_be_any_payload_of_the_table() {
    let files: Files = &[("send/body.html", b"<p>x</p>")];
    let rows: Vec<(&str, String, Files)> = vec![
        (
            "body html",
            step("request = { method = \"POST\", target = \"/\", body = { html = \"<p>x</p>\" } }"),
            &[],
        ),
        (
            "body html_file",
            step(
                "request = { method = \"POST\", target = \"/\", body = { html_file = \"send/body.html\" } }",
            ),
            files,
        ),
    ];
    assert_none(
        "payloads of the table refused in a request body",
        &refused_rows(&rows),
    );
}

#[test]
fn malformed_requests_and_responses_are_refused() {
    let req = |expect: &str| {
        step(&format!(
            "request = {{ target = \"/\" }}\nexpect = {{ {expect} }}"
        ))
    };
    let rows: Vec<(&str, String, Files, &[&str])> = vec![
        (
            "target without slash",
            step("request = { target = \"notes\" }"),
            &[],
            &["target", "notes"],
        ),
        (
            "unknown version",
            step("request = { target = \"/\", version = \"3\" }"),
            &[],
            &["version", "3"],
        ),
        (
            "unknown request key",
            step("request = { target = \"/\", path = \"/x\" }"),
            &[],
            &["path"],
        ),
        ("unknown expect key", req("code = 200"), &[], &["code"]),
        ("status as text", req("status = \"200\""), &[], &["status"]),
        (
            "expect without request",
            step("expect = { status = 200 }"),
            &[],
            &["expect", "action"],
        ),
        (
            "headers with headers_include",
            req("headers = [[\"a\", \"b\"]], headers_include = [[\"a\", \"b\"]]"),
            &[],
            &["headers_include"],
        ),
        (
            "Server expected",
            req("headers_include = [[\"Server\", \"x\"]]"),
            &[],
            &["server"],
        ),
        (
            "Date expected",
            req("headers = [[\"date\", \"x\"]]"),
            &[],
            &["date"],
        ),
        (
            "x-ryo-* expected",
            req("headers_include = [[\"X-Ryo-Trace\", \"1\"]]"),
            &[],
            &["x-ryo-trace"],
        ),
        (
            "Content-Length expected",
            req("headers_include = [[\"content-length\", \"3\"]]"),
            &[],
            &["content-length"],
        ),
        (
            "Transfer-Encoding expected",
            req("headers_include = [[\"Transfer-Encoding\", \"chunked\"]]"),
            &[],
            &["transfer-encoding"],
        ),
        (
            "Connection expected",
            req("headers_include = [[\"connection\", \"close\"]]"),
            &[],
            &["connection"],
        ),
        (
            "Keep-Alive expected",
            req("headers_include = [[\"keep-alive\", \"5\"]]"),
            &[],
            &["keep-alive"],
        ),
        (
            "Content-Encoding expected",
            req("headers_include = [[\"content-encoding\", \"gzip\"]]"),
            &[],
            &["content-encoding"],
        ),
        (
            "Date expected absent",
            req("headers_absent = [\"date\"]"),
            &[],
            &["date"],
        ),
        (
            "etag without a hole",
            req("headers_include = [[\"etag\", \"\\\"abc\\\"\"]]"),
            &[],
            &["etag"],
        ),
        (
            "body with two payload keys",
            req("body = { text = \"a\", hex = \"00\" }"),
            &[],
            &["body"],
        ),
        (
            "hole in a target",
            step("request = { target = \"/notes/{{*}}\" }"),
            &[],
            &["target", "hole", "{{*}}"],
        ),
        (
            "capture in a header sent",
            step("request = { target = \"/\", headers = [[\"x-a\", \"{{?a}}\"]] }"),
            &[],
            &["header", "x-a", "{{?a}}", "capture"],
        ),
        (
            "capture in a body sent",
            step("request = { method = \"POST\", target = \"/\", body = { text = \"{{?a}}\" } }"),
            &[],
            &["body", "{{?a}}", "capture"],
        ),
        (
            "request body file outside the case",
            step(
                "request = { method = \"POST\", target = \"/\", body = { text_file = \"../b.txt\" } }",
            ),
            &[],
            &["../b.txt"],
        ),
    ];
    assert_none(
        "malformed requests/responses not refused clearly",
        &accepted_rows(&rows),
    );
}

// ───────────────────────────── templates ─────────────────────────────

#[test]
fn templates_and_variables_are_checked_when_the_case_is_loaded() {
    let ok: Vec<(&str, String, Files)> = vec![
        (
            "capture then use",
            format!(
                "{SCRIPT}{CAPTURE_ID}\n[[step]]\nrequest = {{ target = \"/notes/{{{{id}}}}\", headers = [[\"x-id\", \"{{{{id}}}}\"]] }}\n"
            ),
            &[],
        ),
        (
            "literal braces",
            step(
                "request = { target = \"/\" }\nexpect = { body = { text = \"{{{}}not a hole}}\" } }",
            ),
            &[],
        ),
        (
            "names with digits and underscores",
            format!(
                "{SCRIPT}\n[[step]]\nrequest = {{ target = \"/\" }}\nexpect = {{ body = {{ text = \"{{{{?_a1}}}}-{{{{?b_2}}}}\" }} }}\n\n[[step]]\nrequest = {{ target = \"/{{{{_a1}}}}/{{{{b_2}}}}\" }}\n"
            ),
            &[],
        ),
        (
            "a capture in a single journal entry",
            format!(
                "{SCRIPT}\n[[step]]\nexpect_events = [{{ event = \"A\", value = '{{{{?v}}}}' }}]\n"
            ),
            &[],
        ),
        (
            "captures in an ordered list of journal entries",
            format!(
                "{SCRIPT}\n[[step]]\nexpect_events = [{{ event = \"A\", value = '{{{{?v}}}}' }}, {{ event = \"B\", value = '{{{{?w}}}}' }}]\nordered = true\n"
            ),
            &[],
        ),
    ];
    assert_none("valid templates refused", &refused_rows(&ok));

    let bad: Vec<(&str, String, Files, &[&str])> = vec![
        (
            "use before capture",
            step("request = { target = \"/notes/{{id}}\" }"),
            &[],
            &["id"],
        ),
        (
            "captured twice",
            format!("{SCRIPT}{CAPTURE_ID}{CAPTURE_ID}"),
            &[],
            &["id"],
        ),
        (
            "upper-case name",
            step("request = { target = \"/\" }\nexpect = { body = { text = \"{{?Id}}\" } }"),
            &[],
            &["Id"],
        ),
        (
            "name starting with a digit",
            step("request = { target = \"/\" }\nexpect = { body = { text = \"{{?1a}}\" } }"),
            &[],
            &["1a"],
        ),
        (
            "unclosed hole",
            step("request = { target = \"/\" }\nexpect = { body = { text = \"{{?id\" } }"),
            &[],
            &["{{", "id", "unclosed", "unterminated"],
        ),
        (
            "capture in expect_any_order",
            step(
                "concurrent = [{ target = \"/a\" }, { target = \"/b\" }]\nexpect_any_order = [{ body = { text = \"{{?x}}\" } }, { status = 200 }]",
            ),
            &[],
            &["capture", "expect_any_order", "x"],
        ),
        (
            "capture in a table row",
            format!(
                "{SCRIPT_DB}\n[[step]]\nexpect_table = {{ table = \"note\", rows = [{{ id = \"{{{{?x}}}}\" }}] }}\n"
            ),
            &[],
            &["capture", "x"],
        ),
        (
            "captures in an unordered list of two entries",
            format!(
                "{SCRIPT}\n[[step]]\nexpect_events = [{{ event = \"A\", value = '{{{{?v}}}}' }}, {{ event = \"B\" }}]\n"
            ),
            &[],
            &["capture", "ordered", "v"],
        ),
        (
            "capture in a stub url",
            step("stub = { method = \"GET\", url = \"https://api.test/{{?x}}\", status = 200 }"),
            &[],
            &["capture", "stub", "x"],
        ),
    ];
    assert_none(
        "invalid templates not refused clearly",
        &accepted_rows(&bad),
    );
}

// ───────────────────────────── script steps ─────────────────────────────

#[test]
fn every_documented_script_step_is_accepted() {
    let all = format!(
        r#"{SCRIPT_DB}
[setup]
clock = 2026-03-01T09:00:00Z
env = {{ API_KEY = "test-key" }}

[[step]]
stub = {{ method = "POST", url = "https://pay.test/charge", times = 1, status = 201, headers = [["content-type", "application/json"]], body = {{ json = '{{"ok":true}}' }} }}

[[step]]
stub = {{ method = "GET", url = "https://pay.test/{{{{*}}}}", failure = "connection" }}

[[step]]
stub = {{ method = "GET", url = "https://slow.test/", failure = "timeout" }}

[[step]]
request = {{ method = "POST", target = "/notes", body = {{ json = '{{"title":"Hi"}}' }}, label = "created" }}
expect = {{ status = 201, body = {{ json = '{{"id":"{{{{?id}}}}","title":"Hi"}}' }} }}

[[step]]
expect_commits = [{{ tables = ["note"], label = "commit" }}]

[[step]]
expect_order = ["commit", "created"]

[[step]]
concurrent = [{{ target = "/notes/{{{{id}}}}" }}, {{ target = "/notes/missing" }}]
expect_any_order = [{{ status = 200 }}, {{ status = 404 }}]

[[step]]
connect = {{ conn = "a", target = "/chat", label = "joined" }}
expect = {{ status = 101 }}

[[step]]
connect = {{ conn = "b", target = "/chat" }}

[[step]]
send = {{ conn = "a", text = "hello" }}

[[step]]
send = {{ conn = "a", hex = "00ff" }}

[[step]]
expect_messages = {{ conn = "b", messages = [{{ text = "hello" }}, {{ hex = "00ff" }}] }}

[[step]]
expect_messages = {{ conn = "a", messages = [] }}
ordered = false

[[step]]
expect_same_messages = ["a", "b"]

[[step]]
close = {{ conn = "a", code = 1000, reason = "bye" }}

[[step]]
close = {{ conn = "b" }}

[[step]]
expect_messages = {{ conn = "b", messages = [], closed = 1000 }}

[[step]]
open = {{ conn = "t", target = "/ticks" }}
expect = {{ status = 200, headers_include = [["content-type", "text/event-stream"]] }}

[[step]]
expect_body = {{ conn = "t", body = {{ text = "data: {{{{*}}}}\n\n" }}, ended = false }}

[[step]]
close = {{ conn = "t" }}

[[step]]
call = "count_notes"

[[step]]
call = "notes.find"
input = {{ text = "{{{{id}}}}" }}
returns = {{ json = '{{"id":"{{{{id}}}}"}}' }}

[[step]]
call = "boom"
faults = "overflow"

[[step]]
advance_ms = 60000

[[step]]
run_jobs = true

[[step]]
refuse_commits = 2

[[step]]
expect_events = [{{ event = "NoteCreated", value = '{{"id":"{{{{id}}}}"}}', label = "ev" }}]

[[step]]
expect_jobs = [{{ job = "send_receipt", args = '{{"note":"{{{{id}}}}"}}', at = 2026-03-01T09:01:00Z }}]

[[step]]
expect_published = [{{ topic = "notes", key = '"{{{{id}}}}"', message = '{{"id":"{{{{id}}}}"}}' }}]

[[step]]
expect_outbound = [{{ method = "POST", url = "https://pay.test/charge", headers_include = [["content-type", "application/json"]], body = {{ json = '{{"amount":1}}' }} }}]

[[step]]
expect_mail = [{{ to = "a@b.test", subject = "Hi", body = "Hello" }}]

[[step]]
expect_mail = []

[[step]]
expect_events = [{{ event = "A" }}, {{ event = "B" }}]
ordered = true

[[step]]
expect_table = {{ table = "note", rows = [{{ id = "{{{{id}}}}", title = "Hi", archived_at = {{ null = true }} }}] }}
"#
    );
    if let Err(e) = load_one(&all, &[]) {
        panic!(
            "a script using every documented step is refused: {}",
            e.message
        );
    }
    let start_fails = format!("{SCRIPT}\n[setup]\nstart_fails = true\n");
    load_one(&start_fails, &[]).expect("a script whose startup fails has no steps");
}

#[test]
fn malformed_script_steps_are_refused() {
    let rows: Vec<(&str, String, Files, &[&str])> = vec![
        (
            "two actions in one step",
            step("request = { target = \"/\" }\nadvance_ms = 5"),
            &[],
            &["advance_ms", "request", "action"],
        ),
        (
            "no action",
            step("label = \"x\""),
            &[],
            &["action", "label", "step"],
        ),
        ("unknown action", step("sleep_ms = 5"), &[], &["sleep_ms"]),
        (
            "expect_any_order without concurrent",
            step("expect_any_order = [{ status = 200 }]"),
            &[],
            &["expect_any_order", "action"],
        ),
        (
            "concurrent with one request",
            step("concurrent = [{ target = \"/a\" }]\nexpect_any_order = [{ status = 200 }]"),
            &[],
            &["concurrent"],
        ),
        (
            "fewer expectations than concurrent requests",
            step(
                "concurrent = [{ target = \"/a\" }, { target = \"/b\" }]\nexpect_any_order = [{ status = 200 }]",
            ),
            &[],
            &["expect_any_order", "concurrent"],
        ),
        (
            "send on an unknown connection",
            step("send = { conn = \"c9\", text = \"x\" }"),
            &[],
            &["c9"],
        ),
        (
            "expect_table without a database",
            step("expect_table = { table = \"note\", rows = [] }"),
            &[],
            &["database"],
        ),
        (
            "expect_order with an unknown label",
            step("expect_order = [\"nope\", \"never\"]"),
            &[],
            &["nope", "never"],
        ),
        (
            "a label used twice",
            format!(
                "{SCRIPT}\n[[step]]\nrequest = {{ target = \"/a\", label = \"dup\" }}\n\n[[step]]\nrequest = {{ target = \"/b\", label = \"dup\" }}\n"
            ),
            &[],
            &["dup"],
        ),
        (
            "negative advance_ms",
            step("advance_ms = -1"),
            &[],
            &["advance_ms"],
        ),
        (
            "unknown stub failure",
            step("stub = { method = \"GET\", url = \"https://a.test/\", failure = \"dns\" }"),
            &[],
            &["dns", "failure"],
        ),
        (
            "stub failure with a status",
            step(
                "stub = { method = \"GET\", url = \"https://a.test/\", failure = \"timeout\", status = 200 }",
            ),
            &[],
            &["failure", "status"],
        ),
        (
            "unknown stub key",
            step("stub = { method = \"GET\", url = \"https://a.test/\", status = 200, delay = 1 }"),
            &[],
            &["delay"],
        ),
        (
            "unknown commit field",
            step("expect_commits = [{ table = [\"x\"] }]"),
            &[],
            &["table"],
        ),
        (
            "job due time as text",
            step("expect_jobs = [{ job = \"j\", at = \"tomorrow\" }]"),
            &[],
            &["at"],
        ),
        (
            "unknown mail field",
            step("expect_mail = [{ to = \"a@b.test\", from = \"c@d.test\" }]"),
            &[],
            &["from"],
        ),
        (
            "ordered on a request step",
            step("request = { target = \"/\" }\nordered = true"),
            &[],
            &["ordered"],
        ),
        (
            "unknown step key",
            step("request = { target = \"/\" }\nnote = \"why\""),
            &[],
            &["note"],
        ),
        (
            "unknown connect key",
            step("connect = { conn = \"a\", target = \"/chat\", protocol = \"x\" }"),
            &[],
            &["protocol"],
        ),
        (
            "expect_body on a socket",
            format!(
                "{SCRIPT}\n[[step]]\nconnect = {{ conn = \"a\", target = \"/chat\" }}\n\n[[step]]\nexpect_body = {{ conn = \"a\", body = {{ text = \"x\" }} }}\n"
            ),
            &[],
            &["a", "stream", "socket"],
        ),
    ];
    assert_none("malformed steps not refused clearly", &accepted_rows(&rows));
}

/// "Every table refuses keys it does not know" (README, `case.toml`): the
/// tables of the script steps and of the journal entries.
#[test]
fn every_step_table_refuses_a_key_it_does_not_know() {
    let socket = "\n[[step]]\nconnect = { conn = \"a\", target = \"/chat\" }\n";
    let stream = "\n[[step]]\nopen = { conn = \"t\", target = \"/ticks\" }\n";
    let rows: Vec<(&str, String, Files, &[&str])> = vec![
        (
            "open",
            step("open = { conn = \"t\", target = \"/ticks\", retry = 1 }"),
            &[],
            &["retry"],
        ),
        (
            "send",
            format!(
                "{SCRIPT}{socket}\n[[step]]\nsend = {{ conn = \"a\", text = \"x\", binary = true }}\n"
            ),
            &[],
            &["binary"],
        ),
        (
            "close",
            format!(
                "{SCRIPT}{socket}\n[[step]]\nclose = {{ conn = \"a\", code = 1000, why = \"x\" }}\n"
            ),
            &[],
            &["why"],
        ),
        (
            "expect_messages",
            format!(
                "{SCRIPT}{socket}\n[[step]]\nexpect_messages = {{ conn = \"a\", messages = [], count = 0 }}\n"
            ),
            &[],
            &["count"],
        ),
        (
            "a socket message",
            format!(
                "{SCRIPT}{socket}\n[[step]]\nexpect_messages = {{ conn = \"a\", messages = [{{ text = \"x\", json = \"1\" }}] }}\n"
            ),
            &[],
            &["json", "message"],
        ),
        (
            "expect_body",
            format!(
                "{SCRIPT}{stream}\n[[step]]\nexpect_body = {{ conn = \"t\", body = {{ text = \"x\" }}, closed = true }}\n"
            ),
            &[],
            &["closed"],
        ),
        (
            "expect_table",
            format!(
                "{SCRIPT_DB}\n[[step]]\nexpect_table = {{ table = \"note\", rows = [], order_by = \"id\" }}\n"
            ),
            &[],
            &["order_by"],
        ),
        (
            "an event entry",
            step("expect_events = [{ event = \"A\", payload = \"{}\" }]"),
            &[],
            &["payload"],
        ),
        (
            "a job entry",
            step("expect_jobs = [{ job = \"j\", queue = \"default\" }]"),
            &[],
            &["queue"],
        ),
        (
            "a published entry",
            step("expect_published = [{ topic = \"t\", channel = \"c\" }]"),
            &[],
            &["channel"],
        ),
        (
            "an outbound entry",
            step(
                "expect_outbound = [{ method = \"GET\", url = \"https://a.test/\", headers = [] }]",
            ),
            &[],
            &["headers"],
        ),
        (
            "a stub's body",
            step(
                "stub = { method = \"GET\", url = \"https://a.test/\", status = 200, body = { text = \"x\", gzip = true } }",
            ),
            &[],
            &["gzip", "body"],
        ),
        (
            "a call step",
            step("call = \"f\"\ncommit = false"),
            &[],
            &["commit"],
        ),
    ];
    assert_none(
        "unknown keys in step tables not refused clearly",
        &accepted_rows(&rows),
    );
}

// ───────────────────────────── discovery and the program ─────────────────────────────

#[test]
fn discovery_finds_cases_by_case_toml_and_names_them_by_path() {
    let reg = registry();
    let cases = Cases::new();
    let r = reject("");
    cases
        .case("24-codecs/json/b-case", &r)
        .case("24-codecs/json/a-case", &r)
        .case("02-lexical/x", &r)
        // A `case.toml` in a case's `package/` is a file of the program.
        .case("02-lexical/x/package/inner", &r)
        // Directories whose names begin with `.` are skipped.
        .case(".hidden/y", &r)
        .case("13-responses/.draft", &r)
        // Other files are ignored.
        .file("02-lexical/x/notes.md", b"lane notes")
        .file("02-lexical/x/.DS_Store", b"\0\0")
        .file("24-codecs/README.txt", b"not a case");
    let suite = cases.load(&reg);
    assert!(suite.errors.is_empty(), "{:?}", suite.errors);
    let ids: Vec<&str> = suite.cases.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "02-lexical/x",
            "24-codecs/json/a-case",
            "24-codecs/json/b-case"
        ],
        "ids are paths under the root with `/`, in order"
    );
    let missing = Suite::load(&cases.root().join("absent"), &reg).expect("no I/O error");
    assert!(missing.cases.is_empty() && missing.errors.is_empty());
}

/// "Symbolic links are refused." (README, "Where cases go"), wherever the
/// link stands in a case: a file of the program, a file an expectation names,
/// or a directory of the program.
#[cfg(unix)]
#[test]
fn symbolic_links_are_refused() {
    use std::os::unix::fs::symlink;
    let reg = registry();
    let cases = Cases::new();
    cases
        .file("outside/target.txt", b"x")
        .file("outside/dir/f.ryo", b"fn f() {}")
        .case("in-package", ACCEPT)
        .case(
            "named-by-expectation",
            &format!("{ACCEPT}[expect]\nsurface = \"expect/s\"\n"),
        )
        .case("package-dir", ACCEPT)
        .file("in-package/package/main.ryo", b"fn main() {}")
        .file("named-by-expectation/expect/.keep", b"")
        .file("package-dir/package/main.ryo", b"fn main() {}");
    let root = cases.root();
    symlink(
        root.join("outside/target.txt"),
        root.join("in-package/package/linked.ryo"),
    )
    .expect("symlink");
    symlink(
        root.join("outside/target.txt"),
        root.join("named-by-expectation/expect/s"),
    )
    .expect("symlink");
    symlink(
        root.join("outside/dir"),
        root.join("package-dir/package/sub"),
    )
    .expect("symlink");
    let suite = cases.load(&reg);
    let loaded: Vec<&str> = suite.cases.iter().map(|c| c.id.as_str()).collect();
    let refused: Vec<&str> = suite.errors.iter().map(|e| e.case.as_str()).collect();
    assert!(
        loaded.is_empty(),
        "cases holding a symbolic link loaded: {loaded:?} (refused: {refused:?})"
    );
}

#[test]
fn the_program_is_package_and_only_package() {
    let case = load_one(
        ACCEPT,
        &[
            ("package/main.ryo", b"fn main() {}"),
            ("package/sub/x.ryo", b"\xff not UTF-8"),
            ("package/assets/a.css", b"p{}"),
            ("expect/ryo.surface", b"s"),
            ("notes.md", b"n"),
        ],
    )
    .expect("loads");
    let files: Vec<&str> = case.program.files().keys().map(String::as_str).collect();
    assert_eq!(
        files,
        ["assets/a.css", "main.ryo", "ryo.toml", "sub/x.ryo"],
        "paths relative to package/, with `/`, plus the supplied manifest"
    );
    assert_eq!(case.program.file("sub/x.ryo"), Some(&b"\xff not UTF-8"[..]));
    assert!(case.program.manifest_supplied());

    let own = load_one(
        ACCEPT,
        &[("package/ryo.toml", b"[package]\nname = \"mine\"\n")],
    )
    .expect("loads");
    assert!(!own.program.manifest_supplied());
    assert_eq!(
        own.program.file("ryo.toml"),
        Some(&b"[package]\nname = \"mine\"\n"[..])
    );
    let empty = load_one(ACCEPT, &[]).expect("a case without package/ is an empty program");
    let names: Vec<&str> = empty.program.files().keys().map(String::as_str).collect();
    assert_eq!(names, ["ryo.toml"]);
}

/// The manifest blocks of the README's "The program" section.
fn readme_manifests() -> (String, String) {
    let text = readme();
    let blocks: Vec<&str> = text
        .split("```toml\n")
        .skip(1)
        .map(|b| b.split("```").next().expect("closed block"))
        .filter(|b| b.contains("[package]") || b.starts_with("[database]"))
        .collect();
    assert_eq!(
        blocks.len(),
        2,
        "two manifest blocks in the README: {blocks:?}"
    );
    (blocks[0].to_owned(), blocks[1].to_owned())
}

#[test]
fn the_supplied_manifest_is_the_one_the_readme_shows() {
    let (plain, database) = readme_manifests();
    assert_eq!(
        DEFAULT_MANIFEST.trim_end(),
        plain.trim_end(),
        "DEFAULT_MANIFEST is the README's text"
    );
    let parse = |t: &[u8]| -> toml::Table {
        toml::from_str(std::str::from_utf8(t).expect("UTF-8")).expect("TOML")
    };
    let without = Program::new(Default::default(), false);
    assert_eq!(
        parse(without.file("ryo.toml").expect("supplied")),
        parse(plain.as_bytes())
    );
    let with = Program::new(Default::default(), true);
    let mut both = parse(plain.as_bytes());
    both.extend(parse(database.as_bytes()));
    assert_eq!(parse(with.file("ryo.toml").expect("supplied")), both);
    assert_eq!(
        parse(DEFAULT_MANIFEST_DATABASE.as_bytes()),
        parse(database.as_bytes())
    );
    let case = load_one(&reject("needs = [\"database\"]\n"), &[]).expect("loads");
    assert_eq!(
        parse(case.program.file("ryo.toml").expect("supplied")),
        both
    );
}

/// Every complete `case.toml` example of the README loads as written; the
/// fragments load inside the smallest case that completes them.
#[test]
fn the_readme_examples_load() {
    let text = readme();
    let blocks: Vec<&str> = text
        .split("```toml\n")
        .skip(1)
        .map(|b| b.split("```").next().expect("closed block"))
        .collect();
    let files: Files = &[
        ("expect/ryo.surface", b"surface"),
        ("expect/page.html", b"<p>page</p>"),
    ];
    let mut bad = Vec::new();
    let mut complete = 0;
    for b in &blocks {
        if b.contains("# accept | reject | vectors | script") {
            // The section's opening example: its own test below.
            complete += 1;
            continue;
        }
        let toml = if b.contains("kind = ") {
            complete += 1;
            (*b).to_owned()
        } else if b.starts_with("[expect.tests]") {
            format!("{ACCEPT}{b}")
        } else if b.starts_with("request = ") {
            // Uses {{term}}: capture it first.
            format!(
                "{SCRIPT}\n[[step]]\nrequest = {{ target = \"/t\" }}\nexpect = {{ body = {{ text = \"{{{{?term}}}}\" }} }}\n\n[[step]]\n{b}"
            )
        } else if b.starts_with("[[step]]\nexpect_jobs") {
            // Uses {{order}}: capture it first.
            format!(
                "{SCRIPT}\n[[step]]\nrequest = {{ target = \"/o\" }}\nexpect = {{ body = {{ text = \"{{{{?order}}}}\" }} }}\n{b}"
            )
        } else {
            continue;
        };
        if let Err(e) = load_one(&toml, files) {
            bad.push(format!("{}\n=> {}", b.trim_end(), e.message));
        }
    }
    assert!(
        complete >= 5,
        "the README's complete examples were found ({complete})"
    );
    assert!(
        bad.is_empty(),
        "README examples refused:\n{}",
        bad.join("\n\n")
    );
}

/// The README's example `case.toml` (the opening of section "`case.toml`"),
/// as written. It is a script case without steps and without
/// `start_fails`; this test holds it to the README's claim that it is a
/// case file.
#[test]
fn the_readme_opening_case_toml_example_loads() {
    let text = readme();
    let block = text
        .split("```toml\n")
        .skip(1)
        .map(|b| b.split("```").next().expect("closed block"))
        .find(|b| b.contains("# accept | reject | vectors | script"))
        .expect("the opening example");
    if let Err(e) = load_one(block, &[]) {
        panic!("the README's opening example is refused: {}", e.message);
    }
}

/// "`title` | Optional, one line." (README, `case.toml`).
#[test]
fn a_title_of_two_lines_is_refused() {
    let rows: Vec<(&str, String, Files, &[&str])> = vec![(
        "title of two lines",
        reject("title = \"one\\ntwo\"\n"),
        &[],
        &["title"],
    )];
    assert_none("a two-line title accepted", &accepted_rows(&rows));
}

/// "Every table refuses keys it does not know, so a misspelt key is an
/// error" (README), and the error names it: here a test's outcome table.
#[test]
fn an_unknown_key_of_a_test_outcome_is_named_in_the_error() {
    let rows: Vec<(&str, String, Files, &[&str])> = vec![(
        "unknown test outcome key",
        format!("{ACCEPT}[expect.tests]\n\"a\" = {{ raises = \"A\" }}\n"),
        &[],
        &["raises"],
    )];
    assert_none("an unknown key not named", &accepted_rows(&rows));
}
