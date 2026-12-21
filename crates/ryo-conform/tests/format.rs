//! The case format: discovery, the package, and every way a case is refused
//! when it is loaded.

mod common;

use common::{registry, write_files};
use ryo_conform::case::{DEFAULT_MANIFEST, DEFAULT_MANIFEST_DATABASE, ModeSet, Suite};
use ryo_conform::report::Report;

fn load(files: &[(&str, &[u8])]) -> (tempfile::TempDir, Suite) {
    let dir = tempfile::tempdir().expect("a temporary directory");
    write_files(dir.path(), files);
    let suite = Suite::load(dir.path(), &registry()).expect("readable");
    (dir, suite)
}

/// The error of the one case in `c/`, whose `case.toml` is `toml`.
fn error_of(toml: &str) -> String {
    error_with(toml, &[])
}

fn error_with(toml: &str, extra: &[(&str, &[u8])]) -> String {
    let mut files: Vec<(String, Vec<u8>)> =
        vec![("c/case.toml".to_owned(), toml.as_bytes().to_vec())];
    files.extend(extra.iter().map(|(p, b)| (format!("c/{p}"), b.to_vec())));
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_slice()))
        .collect();
    let (_dir, suite) = load(&refs);
    assert!(suite.cases.is_empty(), "the case loaded: {toml}");
    assert_eq!(suite.errors.len(), 1);
    assert_eq!(suite.errors[0].case, "c");
    suite.errors[0].message.clone()
}

fn assert_refused(toml: &str, needle: &str) {
    let e = error_of(toml);
    assert!(e.contains(needle), "expected `{needle}` in: {e}");
}

const SCRIPT: &str = "kind = \"script\"\nrules = [\"R-1.3-2\"]\n";

#[test]
fn rules_must_exist_in_the_registry() {
    assert_refused(
        "kind = \"reject\"\nrules = [\"R-2.1-99\"]\n[expect]\nrejected_by = [\"R-2.1-1\"]\n",
        "rules: `R-2.1-99` is not a rule of spec/rules.json",
    );
    assert_refused(
        "kind = \"reject\"\nrules = [\"R-2.1-1\"]\n[expect]\nrejected_by = [\"R-2.1-1\", \"R-0.0-1\"]\n",
        "expect.rejected_by: `R-0.0-1` is not a rule of spec/rules.json",
    );
    assert_refused(
        "kind = \"accept\"\nrules = [\"R-2.1-1\"]\n[expect]\nwarnings = [\"W-1\"]\n",
        "expect.warnings: `W-1` is not a rule",
    );
    assert_refused("kind = \"accept\"\nrules = []\n", "at least one rule");
    assert_refused(
        "kind = \"accept\"\nrules = [\"R-2.1-1\", \"R-2.1-1\"]\n",
        "listed twice",
    );
    assert_refused("kind = \"accept\"\n", "missing field `rules`");
    assert_refused(
        "kind = \"reject\"\nrules = [\"R-2.1-1\"]\n",
        "a reject case lists the rules that reject it",
    );
}

#[test]
fn unknown_keys_kinds_modes_and_needs_are_refused() {
    assert_refused(
        "kind = \"accept\"\nrules = [\"R-2.1-1\"]\nrule = 1\n",
        "unknown field `rule`",
    );
    assert_refused("kind = \"poem\"\nrules = [\"R-2.1-1\"]\n", "kind `poem`");
    assert_refused(
        "format = 2\nkind = \"accept\"\nrules = [\"R-2.1-1\"]\n",
        "format 2 is not understood",
    );
    assert_refused(
        &format!("{SCRIPT}modes = [\"vm\", \"interp\"]\n[[step]]\nrun_jobs = true\n"),
        "unknown mode `interp`",
    );
    assert_refused(
        &format!("{SCRIPT}needs = [\"redis\"]\n[[step]]\nrun_jobs = true\n"),
        "redis",
    );
    assert_refused(
        "kind = \"reject\"\nrules = [\"R-2.1-1\"]\nmodes = [\"vm\"]\n[expect]\nrejected_by = [\"R-2.1-1\"]\n",
        "does not execute the program, so it has no modes",
    );
    assert_refused(
        &format!("{SCRIPT}[[step]]\nrun_jobs = true\nwait = 1\n"),
        "unknown field `wait`",
    );
    assert_refused(
        &format!("{SCRIPT}[[step]]\nrun_jobs = true\nadvance_ms = 5\n"),
        "has advance_ms, run_jobs",
    );
    assert_refused(
        &format!("{SCRIPT}[[step]]\nordered = true\n"),
        "none of its keys is an action",
    );
    assert_refused(
        &format!("{SCRIPT}[[step]]\nrun_jobs = true\nordered = true\n"),
        "`ordered` does not belong",
    );
    assert_refused(
        &format!("{SCRIPT}issues = [\"SF-1\"]\n[[step]]\nrun_jobs = true\n"),
        "SF-NN",
    );
    assert_refused(
        "kind = \"vectors\"\nrules = [\"R-2.1-1\"]\n",
        "at least one [[vector]]",
    );
    assert_refused(SCRIPT, "at least one [[step]]");
    assert_refused(
        "kind = \"accept\"\nrules = [\"R-2.1-1\"]\n[[step]]\nrun_jobs = true\n",
        "[[step]] does not belong in a case of kind accept",
    );
}

/// `issues` names issues of the specification (`SF-NN`, plan ch. 19) and
/// issues found during implementation (`SFI-NN`, numbered as the
/// implementation's issue ledger numbers them, without leading zeros);
/// nothing else.
#[test]
fn issues_are_specification_or_implementation_issue_ids() {
    let reject = |issues: &str| {
        format!(
            "kind = \"reject\"\nrules = [\"R-2.1-1\"]\nissues = {issues}\n[expect]\nrejected_by = [\"R-2.1-1\"]\n"
        )
    };
    let (_dir, suite) = load(&[(
        "c/case.toml",
        reject("[\"SF-13\", \"SFI-6\", \"SFI-16\", \"SF-07\"]").as_bytes(),
    )]);
    assert!(suite.errors.is_empty(), "{:#?}", suite.errors);
    assert_eq!(suite.cases[0].issues, ["SF-13", "SFI-6", "SFI-16", "SF-07"]);
    for bad in [
        "SF-1", "SFI-", "SF-", "SFX-01", "sfi-6", "SFI-6a", "SFI-+6", "SF-13 ", "SFI-06", "SFI-0",
    ] {
        let e = error_of(&reject(&format!("[\"{bad}\"]")));
        assert!(
            e.contains(&format!("`{bad}` is not an issue id")) && e.contains("SFI-NN"),
            "{bad}: {e}"
        );
    }
    assert_refused(&reject("[\"SFI-6\", \"SFI-6\"]"), "`SFI-6` is listed twice");
}

#[test]
fn variables_labels_and_connections_are_checked_before_running() {
    assert_refused(
        &format!("{SCRIPT}[[step]]\nrequest = {{ target = \"/notes/{{{{id}}}}\" }}\n"),
        "variable `id` is used before a step captures it",
    );
    assert_refused(
        &format!(
            "{SCRIPT}[[step]]\nrequest = {{ target = \"/a\" }}\nexpect = {{ body = {{ text = \"{{{{?x}}}}\" }} }}\n[[step]]\nrequest = {{ target = \"/b\" }}\nexpect = {{ body = {{ text = \"{{{{?x}}}}\" }} }}\n"
        ),
        "variable `x` is captured twice",
    );
    assert_refused(
        &format!("{SCRIPT}[[step]]\nexpect_order = [\"a\", \"b\"]\n"),
        "no earlier step defines label `a`",
    );
    assert_refused(
        &format!(
            "{SCRIPT}[[step]]\nrequest = {{ target = \"/a\", label = \"x\" }}\n[[step]]\nrequest = {{ target = \"/b\", label = \"x\" }}\n"
        ),
        "label `x` is used twice",
    );
    assert_refused(
        &format!(
            "{SCRIPT}[[step]]\nexpect_events = [{{ event = \"A\", value = \"{{{{?v}}}}\" }}, {{ event = \"B\" }}]\n"
        ),
        "a capture is not allowed here",
    );
    assert_refused(
        &format!("{SCRIPT}[[step]]\nsend = {{ conn = \"a\", text = \"hi\" }}\n"),
        "no earlier step opened connection `a`",
    );
    assert_refused(
        &format!(
            "{SCRIPT}[[step]]\nopen = {{ conn = \"s\", target = \"/ticks\" }}\n[[step]]\nsend = {{ conn = \"s\", text = \"hi\" }}\n"
        ),
        "is a stream, not a socket",
    );
    assert_refused(
        &format!(
            "{SCRIPT}[[step]]\nrequest = {{ target = \"/a\" }}\nexpect = {{ body = {{ text = \"{{{{oops\" }} }}\n"
        ),
        "expect.body",
    );
    assert_refused(
        &format!("{SCRIPT}[[step]]\nrequest = {{ target = \"/{{{{*}}}}\" }}\n"),
        "holes are for expectations",
    );
    assert_refused(
        &format!(
            "{SCRIPT}[[step]]\nconcurrent = [{{ target = \"/a\" }}, {{ target = \"/b\" }}]\nexpect_any_order = [{{ body = {{ text = \"{{{{?x}}}}\" }} }}, {{ status = 200 }}]\n"
        ),
        "a capture is not allowed",
    );
}

#[test]
fn expectations_on_implementation_defined_parts_are_refused() {
    for header in ["Server", "date", "X-Ryo-Request-Id", "content-length"] {
        assert_refused(
            &format!(
                "{SCRIPT}[[step]]\nrequest = {{ target = \"/\" }}\nexpect = {{ headers_include = [[\"{header}\", \"x\"]] }}\n"
            ),
            "it is never compared",
        );
    }
    assert_refused(
        &format!(
            "{SCRIPT}[[step]]\nrequest = {{ target = \"/\" }}\nexpect = {{ headers_include = [[\"etag\", \"\\\"abc\\\"\"]] }}\n"
        ),
        "the text of an ETag is implementation-defined",
    );
    assert_refused(
        &format!("{SCRIPT}[setup]\nenv = {{ DATABASE_URL = \"x\" }}\n[[step]]\nrun_jobs = true\n"),
        "DATABASE_URL belongs to the driver",
    );
    assert_refused(
        &format!("{SCRIPT}[[step]]\nexpect_table = {{ table = \"note\", rows = [] }}\n"),
        "tables exist only in a case with needs = [\"database\"]",
    );
    assert_refused(
        &format!("{SCRIPT}[setup]\nclock = 2026-01-01\n[[step]]\nrun_jobs = true\n"),
        "with an offset",
    );
}

#[test]
fn referenced_files_stay_inside_the_case() {
    let e = error_with(
        "kind = \"accept\"\nrules = [\"R-29.3-2\"]\n[expect]\nsurface = \"../secret\"\n",
        &[],
    );
    assert!(
        e.contains("must be a relative path inside the case directory"),
        "{e}"
    );
    let e = error_with(
        "kind = \"accept\"\nrules = [\"R-29.3-2\"]\n[expect]\nsurface = \"expect/none\"\n",
        &[],
    );
    assert!(e.contains("expect.surface: `expect/none`"), "{e}");
}

#[test]
fn discovery_finds_cases_by_their_case_toml_in_order() {
    let accept = b"kind = \"accept\"\nrules = [\"R-2.1-1\"]\n" as &[u8];
    let (_dir, suite) = load(&[
        ("b/case.toml", accept),
        ("a/x/case.toml", accept),
        ("a/y/notes.txt", b"not a case"),
        (".hidden/case.toml", b"not toml at all"),
        ("a/x/package/.DS_Store", b"\0\0"),
        ("a/x/package/main.ryo", b"fn f() -> int { 1 }\n"),
        ("a/x/harness/expected.json", b"{}"),
    ]);
    assert!(suite.errors.is_empty(), "{:#?}", suite.errors);
    let ids: Vec<&str> = suite.cases.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["a/x", "b"]);
    // The package is `package/` only, without Finder metadata, plus the
    // supplied manifest.
    let files: Vec<&str> = suite.cases[0]
        .program
        .files()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(files, ["main.ryo", "ryo.toml"]);
    assert!(suite.cases[0].program.manifest_supplied());
    assert_eq!(
        suite.cases[0].program.file("ryo.toml"),
        Some(DEFAULT_MANIFEST.as_bytes())
    );
}

/// The final review's probe: a `case.toml` inside a case was skipped, so
/// the case below dropped out of the suite and its coverage without a word,
/// and a stray `case.toml` at a group's level swallowed the group. It is now
/// a case error of the outer case, naming the inner file; one inside the
/// outer case's `package/` is a file of the program.
#[test]
fn a_case_inside_a_case_is_a_case_error() {
    let accept = b"kind = \"accept\"\nrules = [\"R-2.1-1\"]\n" as &[u8];
    let (_dir, suite) = load(&[
        ("outer/case.toml", accept),
        ("outer/inner-ok/case.toml", accept),
        ("24-codecs/case.toml", accept),
        ("24-codecs/json/a/case.toml", accept),
        ("24-codecs/json/b/case.toml", accept),
        ("program/case.toml", accept),
        ("program/package/case.toml", b"a file of the program"),
        ("program/package/main.ryo", b""),
        ("alone/case.toml", accept),
    ]);
    let loaded: Vec<&str> = suite.cases.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(loaded, ["alone", "program"], "{:#?}", suite.errors);
    let refused: Vec<(&str, &str)> = suite
        .errors
        .iter()
        .map(|e| (e.case.as_str(), e.message.as_str()))
        .collect();
    assert_eq!(
        refused.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
        ["24-codecs", "outer"],
        "{refused:?}"
    );
    for (case, message) in &refused {
        assert!(
            message.contains("a case inside a case"),
            "{case}: {message}"
        );
    }
    assert!(
        refused[0].1.starts_with("`json/a/case.toml`"),
        "the first inner case in name order: {refused:?}"
    );
    assert!(
        refused[1].1.starts_with("`inner-ok/case.toml`"),
        "{refused:?}"
    );
    let files: Vec<&str> = suite.cases[1]
        .program
        .files()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(files, ["case.toml", "main.ryo", "ryo.toml"]);
}

#[test]
fn the_supplied_manifest_names_the_database_and_a_written_one_is_kept() {
    let (_dir, suite) = load(&[
        ("db/case.toml", b"kind = \"script\"\nrules = [\"R-1.3-3\"]\nneeds = [\"database\"]\n[[step]]\nrun_jobs = true\n"),
        ("own/case.toml", b"kind = \"accept\"\nrules = [\"R-2.1-1\"]\n"),
        ("own/package/ryo.toml", b"[package]\nname = \"mine\"\n"),
    ]);
    assert!(suite.errors.is_empty(), "{:#?}", suite.errors);
    let db = &suite.cases[0].program;
    let expected = format!("{DEFAULT_MANIFEST}{DEFAULT_MANIFEST_DATABASE}");
    assert_eq!(db.file("ryo.toml"), Some(expected.as_bytes()));
    let own = &suite.cases[1].program;
    assert!(!own.manifest_supplied());
    assert_eq!(
        own.file("ryo.toml"),
        Some(b"[package]\nname = \"mine\"\n".as_slice())
    );
}

#[cfg(unix)]
#[test]
fn symbolic_links_are_refused() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    write_files(
        dir.path(),
        &[
            ("c/case.toml", b"kind = \"accept\"\nrules = [\"R-2.1-1\"]\n"),
            ("c/real.ryo", b""),
        ],
    );
    std::fs::create_dir_all(dir.path().join("c/package")).expect("mkdir");
    std::os::unix::fs::symlink(
        dir.path().join("c/real.ryo"),
        dir.path().join("c/package/main.ryo"),
    )
    .expect("symlink");
    let suite = Suite::load(dir.path(), &registry()).expect("readable");
    assert!(
        suite.errors[0]
            .message
            .contains("symbolic links are not allowed"),
        "{:?}",
        suite.errors
    );
}

/// A link is refused wherever it stands in a case, used or not (an
/// expectation file, `package/` itself, `case.toml`, a lane's own files), and
/// where cases are searched for; the other cases still load.
#[cfg(unix)]
#[test]
fn symbolic_links_are_refused_wherever_they_stand() {
    use std::os::unix::fs::symlink;
    const ACCEPT: &[u8] = b"kind = \"accept\"\nrules = [\"R-2.1-1\"]\n";
    let dir = tempfile::tempdir().expect("a temporary directory");
    let root = dir.path();
    write_files(
        root,
        &[
            ("outside/s", b"surface"),
            ("outside/case.toml", ACCEPT),
            ("outside/package/main.ryo", b""),
            ("good/case.toml", ACCEPT),
            (
                "expect-file/case.toml",
                b"kind = \"accept\"\nrules = [\"R-2.1-1\"]\n[expect]\nsurface = \"expect/s\"\n",
            ),
            ("expect-file/expect/.keep", b""),
            ("package-link/case.toml", ACCEPT),
            ("manifest-link/package/main.ryo", b""),
            ("lane-file/case.toml", ACCEPT),
        ],
    );
    let link = |from: &str, to: &str| symlink(root.join(from), root.join(to)).expect("symlink");
    link("outside/s", "expect-file/expect/s");
    link("outside/package", "package-link/package");
    link("outside/case.toml", "manifest-link/case.toml");
    link("outside/s", "lane-file/notes.md");
    link("outside", "linked-dir");
    let suite = Suite::load(root, &registry()).expect("readable");
    let loaded: Vec<&str> = suite.cases.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(loaded, ["good", "outside"], "{:?}", suite.errors);
    let refused: Vec<(&str, &str)> = suite
        .errors
        .iter()
        .map(|e| (e.case.as_str(), e.message.as_str()))
        .collect();
    assert_eq!(
        refused.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
        [
            "linked-dir",
            "expect-file",
            "lane-file",
            "manifest-link",
            "package-link"
        ],
        "{refused:?}"
    );
    for (case, message) in &refused {
        assert!(message.contains("symbolic link"), "{case}: {message}");
    }
    assert!(refused[1].1.contains("`expect/s`"), "{refused:?}");
}

#[test]
fn titles_are_one_line_of_text() {
    let reject = |extra: &str| {
        format!(
            "kind = \"reject\"\nrules = [\"R-2.1-1\"]\n{extra}[expect]\nrejected_by = [\"R-2.1-1\"]\n"
        )
    };
    assert_refused(
        &reject("title = \"one\\ntwo\"\n"),
        "title: a title is one line",
    );
    assert_refused(&reject("title = \"one\\rtwo\"\n"), "U+000D");
    assert_refused(&reject("title = \"a\\tb\"\n"), "U+0009");
    assert_refused(&reject("title = \"a\\u2028b\"\n"), "U+2028");
    assert_refused(&reject("title = \"  \"\n"), "title: an empty title");
    let (_dir, suite) = load(&[(
        "c/case.toml",
        reject("title = \"a title — with “quotes” and ünïcode\"\n").as_bytes(),
    )]);
    assert!(suite.errors.is_empty(), "{:?}", suite.errors);
}

#[test]
fn hand_read_tables_name_the_test_the_column_and_the_key() {
    let accept =
        |tests: &str| format!("kind = \"accept\"\nrules = [\"R-29.6-1\"]\n[expect.tests]\n{tests}");
    assert_refused(
        &accept("\"a test\" = { raises = \"A\" }\n"),
        "expect.tests.\"a test\": `raises` is not a key of a test's outcome",
    );
    assert_refused(
        &accept("\"t\" = { throws = \"A\", fault = \"overflow\" }\n"),
        "expect.tests.\"t\": give exactly one of throws, fault",
    );
    assert_refused(
        &accept("\"t\" = { throws = 1 }\n"),
        "expect.tests.\"t\".throws: write a name as a string, not an integer",
    );
    assert_refused(
        &accept("\"t\" = { fault = \"\" }\n"),
        "expect.tests.\"t\".fault: the name is empty",
    );
    assert_refused(
        &accept("\"t\" = 3\n"),
        "expect.tests.\"t\": write one of pass, fail",
    );
    assert_refused(
        &accept("\"t\" = \"passes\"\n"),
        "`passes` is not one of pass, fail",
    );
    assert_refused(
        "kind = \"accept\"\nrules = [\"R-29.6-1\"]\n[expect]\ntests = true\n",
        "expect.tests: write \"pass\" or a table of tests, not a boolean",
    );
    let table = |row: &str| {
        format!(
            "{SCRIPT}needs = [\"database\"]\n[[step]]\nexpect_table = {{ table = \"note\", rows = [{row}] }}\n"
        )
    };
    assert_refused(
        &table("{ title = { nul = true } }"),
        "expect_table.rows[1].title: `nul` is not a key of a cell",
    );
    assert_refused(
        &table("{ id = 7 }"),
        "expect_table.rows[1].id: write a string, or { null = true }, not an integer",
    );
    assert_refused(
        &table("{ id = { null = false } }"),
        "expect_table.rows[1].id: write a string, or { null = true }",
    );
}

#[test]
fn journal_fields_are_optional_but_a_commit_writes_a_table() {
    let step = |s: &str| format!("{SCRIPT}[[step]]\n{s}\n");
    let (_dir, suite) = load(&[(
        "c/case.toml",
        step(
            "expect_commits = [{}, { label = \"c\" }]\nordered = true\n[[step]]\nexpect_events = [{}]\n[[step]]\nexpect_jobs = [{ at = 2026-01-01T00:00:00Z }]\n[[step]]\nexpect_published = [{ key = '\"k\"' }]\n[[step]]\nexpect_outbound = [{ url = \"https://a.test/{{*}}\" }]\n[[step]]\nexpect_mail = [{ subject = \"Hi\" }]",
        )
        .as_bytes(),
    )]);
    assert!(suite.errors.is_empty(), "{:?}", suite.errors);
    assert_refused(
        &step("expect_commits = [{ tables = [] }]"),
        "expect_commits[1].tables: a commit writes at least one table",
    );
    assert_refused(
        &step("expect_commits = [{ tables = [\"a\", \"a\"] }]"),
        "a table is listed twice",
    );
}

/// A label names an occurrence's position, so it is refused wherever the
/// entry it would name is not determined, exactly where a capture is.
#[test]
fn a_label_is_refused_where_its_entry_is_not_determined() {
    let step = |s: &str| format!("{SCRIPT}[[step]]\n{s}\n");
    for list in [
        "expect_commits = [{ label = \"a\" }, { label = \"b\" }]",
        "expect_commits = [{}, { label = \"b\" }]",
        "expect_events = [{ event = \"A\", label = \"a\" }, { event = \"B\" }]",
        "expect_mail = [{ subject = \"x\" }, { subject = \"y\", label = \"m\" }]",
    ] {
        assert_refused(
            &step(list),
            "which entry a label names is not determined; give the step `ordered = true`",
        );
        let ordered = step(&format!("{list}\nordered = true"));
        let (_dir, suite) = load(&[("c/case.toml", ordered.as_bytes())]);
        assert!(suite.errors.is_empty(), "{list}: {:?}", suite.errors);
    }
    // One entry, or one socket message list (ordered by default): allowed.
    let (_dir, suite) = load(&[(
        "c/case.toml",
        step("expect_commits = [{ label = \"a\" }]").as_bytes(),
    )]);
    assert!(suite.errors.is_empty(), "{:?}", suite.errors);
    assert_refused(
        &step(
            "connect = { conn = \"s\", target = \"/chat\" }\n[[step]]\nexpect_messages = { conn = \"s\", messages = [{ text = \"a\", label = \"x\" }, { text = \"b\" }] }\nordered = false",
        ),
        "expect_messages.messages[1].label: in a list of two or more entries matched in any order",
    );
}

#[test]
fn a_step_without_an_action_names_the_keys_it_has() {
    assert_refused(
        &format!("{SCRIPT}[[step]]\nexpect = {{ status = 200 }}\nordered = true\n"),
        "none of its keys is an action; it has only expect, ordered",
    );
    assert_refused(&format!("{SCRIPT}[[step]]\n"), "this one is empty");
}

#[test]
fn markup_may_be_sent_by_a_request_and_by_a_stub() {
    let (_dir, suite) = load(&[
        (
            "c/case.toml",
            format!(
                "{SCRIPT}[[step]]\nstub = {{ method = \"GET\", url = \"https://a.test/\", status = 200, body = {{ html_file = \"send/page.html\" }} }}\n[[step]]\nrequest = {{ method = \"POST\", target = \"/\", body = {{ html = \"<p>x</p>\" }} }}\n"
            )
            .as_bytes(),
        ),
        ("c/send/page.html", b"<p>page</p>"),
    ]);
    assert!(suite.errors.is_empty(), "{:?}", suite.errors);
    assert_refused(
        &format!(
            "{SCRIPT}[[step]]\nstub = {{ method = \"GET\", url = \"https://a.test/\", status = 200, body = {{ form = [[\"a\", \"b\"]] }} }}\n"
        ),
        "stub.body: `form` is not accepted here",
    );
}

#[test]
fn a_case_error_makes_the_report_invalid() {
    let (_dir, suite) = load(&[
        (
            "good/case.toml",
            b"kind = \"accept\"\nrules = [\"R-2.1-1\"]\n",
        ),
        (
            "bad/case.toml",
            b"kind = \"accept\"\nrules = [\"R-9.9-9\"]\n",
        ),
    ]);
    let report = Report::new(&registry(), &suite, ModeSet::ALL, None);
    assert!(!report.valid() && !report.passed());
    assert_eq!(report.case_errors.len(), 1);
    assert_eq!(report.case_errors[0].case, "bad");
    let text = report.to_text();
    assert!(
        text.contains("case errors:\n  bad: rules: `R-9.9-9` is not a rule"),
        "{text}"
    );
    // The good case still counts toward coverage.
    let r = report
        .rules
        .iter()
        .find(|r| r.id == "R-2.1-1")
        .expect("listed");
    assert_eq!(r.cases, ["good"]);
}

#[test]
fn a_missing_root_is_an_empty_suite() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let suite = Suite::load(&dir.path().join("absent"), &registry()).expect("not an error");
    assert!(suite.cases.is_empty() && suite.errors.is_empty());
}
