//! The suite command's exit statuses (see `suite.rs`), run in-process
//! against a temporary workspace holding `conformance/` and a small
//! `spec/rules.json`.
//!
//! The final review of T-CF-01 found that `--only` naming a part that does
//! not exist loaded no case and exited 0, so a misspelt part in a CI job
//! would pass with nothing checked. A part asked for by name, with `--only`
//! or as a `--root` inside `conformance/`, must now exist.

mod suite_command;

use std::path::Path;

const RULES: &str =
    r#"{"format":1,"spec_sha256":"abc","rules":[{"id":"R-2.1-1","section":"2.1","kind":"item"}]}"#;
const ACCEPT: &str = "kind = \"accept\"\nrules = [\"R-2.1-1\"]\n";

/// A workspace with the registry and, unless `suite` is false, a suite of
/// two cases: `25-config/toml/a` and `24-codecs/b`.
fn workspace(suite: bool) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let write = |path: &str, text: &str| {
        let p = dir.path().join(path);
        std::fs::create_dir_all(p.parent().expect("a parent")).expect("create directories");
        std::fs::write(p, text).expect("write a file");
    };
    write("spec/rules.json", RULES);
    if suite {
        write("conformance/25-config/toml/a/case.toml", ACCEPT);
        write("conformance/24-codecs/b/case.toml", ACCEPT);
        write("conformance/24-codecs/notes.txt", "not a case");
    }
    dir
}

/// The exit status, standard output and standard error of the command run
/// with `args` in `ws`.
fn run(ws: &Path, args: &[&str]) -> (u8, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = suite_command::run(args.iter().map(|a| (*a).to_owned()), ws, &mut out, &mut err)
        .expect("writing to memory does not fail");
    let text = |b: Vec<u8>| String::from_utf8(b).expect("UTF-8");
    (code, text(out), text(err))
}

fn loaded(out: &str) -> &str {
    out.lines()
        .find(|l| l.contains("cases loaded"))
        .unwrap_or_else(|| panic!("no summary line: {out}"))
}

#[test]
fn a_part_that_exists_loads_its_cases() {
    let ws = workspace(true);
    let (code, out, err) = run(ws.path(), &[]);
    assert_eq!(code, 0, "{err}");
    assert!(
        loaded(&out).starts_with("2 cases loaded, 0 case errors"),
        "{out}"
    );
    for args in [
        &["--only", "25-config"][..],
        &["--only", "25-config/toml/"],
        &["--root", "conformance/25-config"],
        &["--root", "conformance/25-config", "--only", "toml"],
    ] {
        let (code, out, err) = run(ws.path(), args);
        assert_eq!(code, 0, "{args:?}: {err}");
        assert!(
            loaded(&out).starts_with("1 cases loaded"),
            "{args:?}: {out}"
        );
    }
}

#[test]
fn a_part_asked_for_by_name_must_exist() {
    let ws = workspace(true);
    for (args, part) in [
        (&["--only", "25-confg"][..], "25-confg"),
        (&["--only", "25-config/tom"], "25-config/tom"),
        (
            &["--root", "conformance/25-config", "--only", "tom"],
            "25-config/tom",
        ),
        // A file is not a part.
        (&["--only", "24-codecs/notes.txt"], "24-codecs/notes.txt"),
    ] {
        let (code, out, err) = run(ws.path(), args);
        assert_eq!(code, 1, "{args:?}: {out}");
        assert!(
            err.contains(&format!("`{part}` is not a directory of the suite")),
            "{args:?}: {err}"
        );
        assert!(out.is_empty(), "no report for a missing part: {out}");
    }
    // A root that does not exist was refused already.
    let (code, _, err) = run(ws.path(), &["--root", "conformance/25-confg"]);
    assert_eq!(code, 1);
    assert!(err.contains("is not a directory"), "{err}");
}

#[test]
fn without_a_suite_only_a_named_part_fails() {
    // `conformance/` may be absent while no lane has written a case.
    let ws = workspace(false);
    let (code, out, err) = run(ws.path(), &[]);
    assert_eq!(code, 0, "{err}");
    assert!(loaded(&out).starts_with("0 cases loaded"), "{out}");
    let (code, _, err) = run(ws.path(), &["--only", "25-config"]);
    assert_eq!(code, 1);
    assert!(
        err.contains("`25-config` is not a directory of the suite"),
        "{err}"
    );
}

#[test]
fn usage_errors_stay_usage_errors() {
    let ws = workspace(true);
    for args in [
        &["--only", "../x"][..],
        &["--only", "a/./b"],
        &["--only"],
        &["--only", ""],
        &["--only", "/"],
        &["--bogus"],
        &["--root"],
    ] {
        let (code, _, err) = run(ws.path(), args);
        assert_eq!(code, 2, "{args:?}: {err}");
        assert!(err.contains("usage:"), "{args:?}: {err}");
    }
    let (code, out, _) = run(ws.path(), &["--help"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("usage:"), "{out}");
}
