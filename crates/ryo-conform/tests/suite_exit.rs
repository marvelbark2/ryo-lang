//! The suite command's exit statuses (see `suite.rs`), run in-process
//! against a temporary workspace holding `conformance/` and a small
//! `spec/rules.json`.
//!
//! The final review of T-CF-01 found that `--only` naming a part that does
//! not exist loaded no case and exited 0, so a misspelt part in a CI job
//! would pass with nothing checked. A part asked for by name, with `--only`
//! or as a `--root` inside `conformance/`, must now exist.
//!
//! The cases run through the adapter that `suite.rs` uses.

mod suite_command;

use ryo_conform::driver::RyoDriver;
use std::path::Path;

const RULES: &str =
    r#"{"format":1,"spec_sha256":"abc","rules":[{"id":"R-2.1-1","section":"2.1","kind":"item"}]}"#;
const ACCEPT: &str = "kind = \"accept\"\nrules = [\"R-2.1-1\"]\n";
/// The program of a case without files is right, so this case fails.
const REJECT: &str =
    "kind = \"reject\"\nrules = [\"R-2.1-1\"]\n\n[expect]\nrejected_by = [\"R-2.1-1\"]\n";

/// A workspace with the registry and, unless `suite` is false, a suite of
/// two cases: `25-config/toml/a` and `24-codecs/b`.
fn workspace(suite: bool) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a temporary directory");
    write(dir.path(), "spec/rules.json", RULES);
    if suite {
        write(dir.path(), "conformance/25-config/toml/a/case.toml", ACCEPT);
        write(dir.path(), "conformance/24-codecs/b/case.toml", ACCEPT);
        write(dir.path(), "conformance/24-codecs/notes.txt", "not a case");
    }
    dir
}

/// Writes a file of a workspace.
fn write(ws: &Path, path: &str, text: &str) {
    let p = ws.join(path);
    std::fs::create_dir_all(p.parent().expect("a parent")).expect("create directories");
    std::fs::write(p, text).expect("write a file");
}

/// The exit status, standard output and standard error of the command run
/// with `args` in `ws`.
fn run(ws: &Path, args: &[&str]) -> (u8, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let args = args.iter().map(|a| (*a).to_owned());
    let code = suite_command::run(args, ws, &RyoDriver, &mut out, &mut err)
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
fn a_suite_without_a_case_shows_nothing_and_fails() {
    let ws = workspace(false);
    let (code, out, _) = run(ws.path(), &[]);
    assert_eq!(code, 1, "{out}");
    assert!(loaded(&out).starts_with("0 cases loaded"), "{out}");
    let says = "mode jit: 0 cases executed: FAILS: no case was executed in it";
    assert!(out.contains(says), "{out}");
    let (code, _, err) = run(ws.path(), &["--only", "25-config"]);
    assert_eq!(code, 1);
    assert!(
        err.contains("`25-config` is not a directory of the suite"),
        "{err}"
    );
}

#[test]
fn a_mode_can_be_asked_for() {
    let ws = workspace(true);
    let (code, out, err) = run(ws.path(), &["--mode", "vm", "--mode", "built"]);
    assert_eq!(code, 0, "{err}");
    let lines = out.lines().filter(|line| line.starts_with("mode "));
    let lines: Vec<&str> = lines.collect();
    let expected = [
        "mode vm: 2 cases executed: holds",
        "mode built: 2 cases executed: holds",
    ];
    assert_eq!(lines, expected);
}

#[test]
fn a_case_for_another_mode_is_in_nobodys_way() {
    let ws = workspace(true);
    let jit_only = "kind = \"vectors\"\nrules = [\"R-2.1-1\"]\nmodes = [\"jit\"]\n\n\
        [[vector]]\nname = \"one\"\ncall = \"f\"\nreturns = { json = \"1\" }\n";
    write(ws.path(), "conformance/24-codecs/c/case.toml", jit_only);
    for (mode, unsupported) in [("vm", false), ("jit", true)] {
        let (code, out, err) = run(ws.path(), &["--mode", mode]);
        assert_eq!(code, 0, "{out}{err}");
        // CI compares this number with the cases that it finds.
        assert!(out.contains("cases: 3 loaded, 0 with errors;"), "{out}");
        let line = format!("mode {mode}: 2 cases executed: holds\n");
        assert!(out.contains(&line), "{out}");
        assert_eq!(
            out.contains("does not support"),
            unsupported,
            "{mode}: {out}"
        );
    }
}

#[test]
fn a_case_that_fails_fails_every_mode() {
    let ws = workspace(true);
    write(ws.path(), "conformance/24-codecs/c/case.toml", REJECT);
    let (code, out, _) = run(ws.path(), &[]);
    assert_eq!(code, 1, "{out}");
    for mode in ["vm", "vm-shadow", "jit", "built"] {
        let line = format!("mode {mode}: 3 cases executed: FAILS\n");
        assert!(out.contains(&line), "{out}");
    }
    assert!(out.contains("24-codecs/c"), "the case is named: {out}");
    let (code, ..) = run(ws.path(), &["--only", "25-config"]);
    assert_eq!(code, 0, "it is in another part");
}

#[test]
fn a_part_that_waits_fails_nothing_and_its_list_has_to_be_right() {
    let ws = workspace(true);
    let list = "conformance/not-yet.toml";
    write(ws.path(), "conformance/24-codecs/c/case.toml", REJECT);
    write(ws.path(), list, "\"24-codecs/c\" = \"T-SE-04\"\n");
    let (code, out, err) = run(ws.path(), &[]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("waits for T-SE-04"), "{out}");
    assert!(out.contains("2 passed"), "{out}");
    for wrong in [
        "\"24-codecs/gone\" = \"T-SE-04\"\n",
        "\"24-codecs/c\" = \"\"\n",
    ] {
        write(ws.path(), list, wrong);
        // A mistake counts whichever part is asked for.
        for args in [&[][..], &["--only", "25-config"]] {
            let (code, out, err) = run(ws.path(), args);
            assert_eq!((code, out.as_str()), (1, ""), "{wrong}");
            assert!(err.contains("not-yet.toml"), "{err}");
        }
    }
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
        &["--mode"],
        &["--mode", "fast"],
    ] {
        let (code, _, err) = run(ws.path(), args);
        assert_eq!(code, 2, "{args:?}: {err}");
        assert!(err.contains("usage:"), "{args:?}: {err}");
    }
    let (code, out, _) = run(ws.path(), &["--help"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("usage:"), "{out}");
}
