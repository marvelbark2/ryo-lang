//! The commands over packages on a disk: how they end, what they say, and
//! what they touch (§29.2).

use ryo_driver::check::command::{self, Options};
use ryo_driver::command::{Color, Console, Exit, elsewhere};
use ryo_driver::fmt;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const TOML: &str = "[package]\nname = \"harbour\"\nedition = \"1\"\nkind = \"lib\"\n";

/// A directory with files.
fn package(files: &[(&str, &str)]) -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("a temporary directory");
    for (path, text) in files {
        let path = directory.path().join(path);
        fs::create_dir_all(path.parent().expect("a parent")).expect("create a directory");
        fs::write(path, text).expect("write a file");
    }
    directory
}

/// Runs a command: how it ended, its output and its errors.
fn ran(run: impl FnOnce(&mut Console<'_>) -> std::io::Result<Exit>) -> (Exit, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let exit = run(&mut Console {
        out: &mut out,
        err: &mut err,
        color: false,
    });
    let text = |bytes| String::from_utf8(bytes).expect("UTF-8");
    (exit.expect("memory takes everything"), text(out), text(err))
}

fn check(root: &Path, options: &Options) -> (Exit, String, String) {
    ran(|console| command::run(root, options, console))
}

fn format(root: &Path) -> (Exit, String, String) {
    ran(|console| fmt::run(root, console))
}

#[test]
fn a_package_without_errors_is_good_as_far_as_this_version_can_tell() {
    let package = package(&[("ryo.toml", TOML), ("a.ryo", "fn a() -> int { 1 }\n")]);
    let (exit, out, err) = check(package.path(), &Options::default());
    assert_eq!((exit, out.as_str()), (Exit::Good, ""));
    assert!(
        err.starts_with("1 source file: 0 errors, 0 warnings\n"),
        "{err}"
    );
    // Silence must not be taken for a good program.
    let checks = "this version checks syntax, names and declared types only; \
                  it does not check bodies, instances, effects, ";
    assert!(err.contains(checks), "{err}");
}

#[test]
fn every_error_is_written_and_the_package_refused() {
    let package = package(&[
        ("ryo.toml", TOML),
        (
            "a.ryo",
            "fn a() -> int { nowhere }\nfn b() -> int { nothing }\n",
        ),
        ("sub/c.ryo", "fn c( {}\n"),
    ]);
    let (exit, out, err) = check(package.path(), &Options::default());
    assert_eq!((exit, out.as_str()), (Exit::Refused, ""));
    for part in [
        "`nowhere`",
        "`nothing`",
        "a.ryo:1:17",
        "a.ryo:2:17",
        "sub/c.ryo:1:7",
    ] {
        assert!(err.contains(part), "{part}: {err}");
    }
    assert!(
        err.contains("2 source files: 3 errors, 0 warnings"),
        "{err}"
    );
}

#[test]
fn json_is_the_whole_output() {
    let package = package(&[("ryo.toml", TOML), ("a.ryo", "fn a() -> int { nowhere }\n")]);
    let json = Options {
        json: true,
        ..Options::default()
    };
    let (exit, out, err) = check(package.path(), &json);
    assert_eq!(exit, Exit::Refused);
    let start =
        "{\"format\":\"ryo-diagnostics\",\"version\":1,\"summary\":{\"errors\":1,\"warnings\":0}";
    assert!(out.starts_with(start), "{out}");
    assert_eq!(
        out.matches('\n').count(),
        1,
        "one document, one line: {out}"
    );
    assert!(!err.contains("nowhere"), "it is said once: {err}");
    fs::write(package.path().join("a.ryo"), "fn a() -> int { 1 }\n").unwrap();
    let (exit, out, _) = check(package.path(), &json);
    assert_eq!(exit, Exit::Good);
    assert!(out.contains("\"diagnostics\":[]"), "{out}");
}

#[test]
fn an_option_that_nobody_has_built_is_no_success() {
    let good = package(&[("ryo.toml", TOML), ("a.ryo", "fn a() -> int { 1 }\n")]);
    let bad = package(&[("ryo.toml", TOML), ("a.ryo", "fn a() -> int { nowhere }\n")]);
    let none = Options::default();
    let options = [
        (
            "--db",
            Options {
                database: true,
                ..none.clone()
            },
        ),
        (
            "--frozen",
            Options {
                frozen: true,
                ..none.clone()
            },
        ),
        (
            "--against",
            Options {
                against: Some(PathBuf::from("ryo.surface")),
                ..none.clone()
            },
        ),
        (
            "--docs",
            Options {
                docs: Some(PathBuf::from("docs")),
                ..none
            },
        ),
    ];
    for (name, options) in options {
        let (exit, _, err) = check(good.path(), &options);
        assert_eq!(exit, Exit::Failed, "{name}: {err}");
        assert!(err.contains(&format!("`{name}` was not done")), "{err}");
        // The errors of the package are said all the same.
        let (exit, _, err) = check(bad.path(), &options);
        assert_eq!(exit, Exit::Refused, "{name}: {err}");
        assert!(err.contains("`nowhere`"), "{err}");
    }
}

#[test]
fn every_option_that_was_not_done_is_named() {
    let package = package(&[("ryo.toml", TOML), ("a.ryo", "fn a() -> int { 1 }\n")]);
    for json in [false, true] {
        let options = Options {
            json,
            database: true,
            frozen: true,
            against: Some(PathBuf::from("ryo.surface")),
            docs: Some(PathBuf::from("docs")),
        };
        let (exit, _, err) = check(package.path(), &options);
        assert_eq!(exit, Exit::Failed, "{err}");
        for name in ["--db", "--frozen", "--against", "--docs"] {
            let sentence = format!("ryo check: `{name}` was not done: ");
            let said = err.lines().filter(|line| line.starts_with(&sentence));
            assert_eq!(said.count(), 1, "{name}: {err}");
        }
    }
}

#[test]
fn a_directory_without_a_package_is_refused() {
    let package = package(&[("a.ryo", "fn a()->int{1}")]);
    let (exit, _, err) = check(package.path(), &Options::default());
    assert_eq!(exit, Exit::Refused);
    assert!(err.contains("ryo.toml"), "{err}");
    let (exit, out, err) = format(package.path());
    assert_eq!((exit, out.as_str()), (Exit::Refused, ""));
    assert!(err.contains("ryo.toml"), "{err}");
    let text = fs::read_to_string(package.path().join("a.ryo")).unwrap();
    assert_eq!(text, "fn a()->int{1}", "nothing is written");
}

#[test]
fn without_a_package_the_one_error_is_that_there_is_none() {
    let package = package(&[
        ("a.ryo", "fn a() -> int { nowhere }\n"),
        ("other/ryo.toml", TOML),
        ("other/b.ryo", "fn b( {}\n"),
    ]);
    let (exit, _, err) = check(package.path(), &Options::default());
    assert_eq!(exit, Exit::Refused);
    assert!(err.contains("there is no `ryo.toml` here"), "{err}");
    let summary = "0 source files: 1 error, 0 warnings";
    assert!(err.contains(summary), "{err}");
}

#[test]
fn a_package_that_cannot_be_read_is_no_refusal() {
    let package = package(&[("ryo.toml/not-a-file", "")]);
    for json in [false, true] {
        let options = Options {
            json,
            ..Options::default()
        };
        let (exit, out, err) = check(package.path(), &options);
        assert_eq!((exit, out.as_str()), (Exit::Failed, ""), "{err}");
        assert!(err.contains("`ryo.toml` cannot be read"), "{err}");
    }
    let (exit, _, err) = format(package.path());
    assert_eq!(exit, Exit::Failed);
    assert!(err.contains("`ryo.toml` cannot be read"), "{err}");
}

#[test]
fn a_dependency_that_was_not_read_is_named() {
    let toml = format!("{TOML}\n[dependencies]\ncharts = {{ path = \"../charts\" }}\n");
    let package = package(&[("ryo.toml", &toml)]);
    let (exit, _, err) = check(package.path(), &Options::default());
    assert_eq!(exit, Exit::Refused, "there is no `ryo.lock`: {err}");
    assert!(
        err.contains("what is used of `charts` was not checked"),
        "{err}"
    );
}

#[test]
fn only_what_changes_is_written() {
    let package = package(&[
        ("ryo.toml", TOML),
        ("a.ryo", "fn a() -> int { 1 }\n"),
        ("b.ryo", "fn b()->int{1}"),
        ("sub/c.ryo", "fn c( {}"),
    ]);
    let at = |path: &str| package.path().join(path);
    let changed = |path: &str| fs::metadata(at(path)).unwrap().modified().unwrap();
    let before = (changed("a.ryo"), changed("sub/c.ryo"));
    let (exit, out, err) = format(package.path());
    assert_eq!((exit, out.as_str()), (Exit::Refused, "b.ryo\n"));
    assert!(err.contains("sub/c.ryo:1:7"), "the error is shown: {err}");
    assert!(err.contains("`sub/c.ryo` stays as it is: 1 error"), "{err}");
    assert_eq!((changed("a.ryo"), changed("sub/c.ryo")), before);
    let text = |path: &str| fs::read_to_string(at(path)).unwrap();
    assert_eq!(text("b.ryo"), "fn b() -> int { 1 }\n");
    assert_eq!(text("sub/c.ryo"), "fn c( {}");
    assert_eq!(text("ryo.toml"), TOML);
}

#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_written_is_named() {
    use std::os::unix::fs::PermissionsExt;
    let old = "fn a()->int{1}";
    let files = [
        ("ryo.toml", TOML),
        ("a.ryo", old),
        ("b.ryo", "fn b()->int{1}"),
    ];
    let package = package(&files);
    let at = |path: &str| package.path().join(path);
    fs::set_permissions(at("a.ryo"), fs::Permissions::from_mode(0o444)).unwrap();
    if fs::OpenOptions::new().write(true).open(at("a.ryo")).is_ok() {
        // Whoever runs this may write everything.
        return;
    }
    let (exit, out, err) = format(package.path());
    assert_eq!((exit, out.as_str()), (Exit::Failed, "b.ryo\n"), "{err}");
    assert!(err.contains("`a.ryo` stays as it is: "), "{err}");
    assert!(err.ends_with("2 source files: 1 rewritten\n"), "{err}");
    let text = |path: &str| fs::read_to_string(at(path)).unwrap();
    assert_eq!(text("a.ryo"), old);
    assert_eq!(text("b.ryo"), "fn b() -> int { 1 }\n");
    let left = fs::read_dir(package.path()).unwrap();
    assert_eq!(left.count(), files.len(), "nothing is left beside them");
}

/// A pipe whose reader has gone.
struct Closed;

impl Write for Closed {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn every_file_is_laid_out_although_nobody_reads_the_report() {
    let bad = "fn bad( {}";
    let files = [
        ("a.ryo", "fn a()->int{1}"),
        ("b.ryo", bad),
        ("c.ryo", "fn c()->int{1}"),
        ("sub/d.ryo", "fn d()->int{1}"),
    ];
    for (out_closed, err_closed) in [(true, false), (false, true), (true, true)] {
        let package = package(&[&[("ryo.toml", TOML)][..], &files].concat());
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut console = Console {
            out: if out_closed { &mut Closed } else { &mut out },
            err: if err_closed { &mut Closed } else { &mut err },
            color: false,
        };
        let error = fmt::run(package.path(), &mut console).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        let text = |path: &str| fs::read_to_string(package.path().join(path)).unwrap();
        for (path, name) in [("a.ryo", "a"), ("c.ryo", "c"), ("sub/d.ryo", "d")] {
            let expected = format!("fn {name}() -> int {{ 1 }}\n");
            assert_eq!(text(path), expected, "{out_closed} {err_closed}");
        }
        assert_eq!(text("b.ryo"), bad);
    }
}

#[cfg(unix)]
#[test]
fn a_name_cannot_write_to_the_terminal() {
    use std::os::unix::fs::PermissionsExt;
    let red = "\u{1b}[31mred\nline";
    let (good, bad) = (format!("{red}.ryo"), format!("{red}-bad.ryo"));
    let toml = format!(
        "{TOML}\n[dependencies]\n\"{}\" = {{ path = \"../red\" }}\n",
        red.escape_default()
            .to_string()
            .replace("\\u{1b}", "\\u001b")
    );
    let package = package(&[
        ("ryo.toml", &toml),
        (&good, "fn a()->int{1}"),
        (&bad, "fn b( {}"),
    ]);
    let seen = "\u{241b}[31mred\u{240a}line";
    let clean = |text: &str| !text.contains('\u{1b}') && !text.contains("red\n");

    let (_, out, err) = format(package.path());
    assert_eq!(out, format!("{seen}.ryo\n"));
    assert!(
        clean(&err) && err.contains(&format!("`{seen}-bad.ryo` stays")),
        "{err:?}"
    );
    let (_, _, err) = check(package.path(), &Options::default());
    assert!(clean(&err), "{err:?}");

    // The sentence about a file that cannot be read names it too.
    let path = package.path().join(&good);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o0)).unwrap();
    if fs::read(&path).is_ok() {
        // Whoever runs this may read everything.
        return;
    }
    let of_check = check(package.path(), &Options::default());
    for (exit, _, err) in [of_check, format(package.path())] {
        assert_eq!(exit, Exit::Failed);
        assert!(clean(&err) && err.contains(seen), "{err:?}");
    }
    let said = said(&["run", &good]).expect("a form of 0.1");
    assert!(clean(&said) && said.contains(seen), "{said:?}");
}

#[cfg(unix)]
#[test]
fn nothing_behind_a_link_is_written() {
    use std::os::unix::fs::symlink;
    let other = package(&[
        ("far.ryo", "fn far()->int{1}"),
        ("dir/a.ryo", "fn a()->int{1}"),
    ]);
    let package = package(&[("ryo.toml", TOML), ("own.ryo", "fn own()->int{1}")]);
    symlink(
        other.path().join("far.ryo"),
        package.path().join("near.ryo"),
    )
    .unwrap();
    symlink(other.path().join("dir"), package.path().join("dir")).unwrap();
    let (_, out, _) = format(package.path());
    assert_eq!(out, "own.ryo\n");
    let text = |path: &str| fs::read_to_string(other.path().join(path)).unwrap();
    assert_eq!(text("far.ryo"), "fn far()->int{1}");
    assert_eq!(text("dir/a.ryo"), "fn a()->int{1}");
}

fn said(arguments: &[&str]) -> Option<String> {
    let arguments: Vec<String> = arguments.iter().map(|&one| one.to_owned()).collect();
    elsewhere(&arguments)
}

#[test]
fn a_command_of_0_1_is_told_where_0_1_is() {
    for call in [
        &["run", "app.ryo"][..],
        &["run", "--port", "3000", "app.ryo"],
        &["check", "app.ryo"],
        &["test", "app.ryo"],
        &["build", "app.ryo", "-o", "app"],
        &["ps"],
        &["format", "app.ryo"],
        &["print-config"],
    ] {
        let said = said(call).unwrap_or_else(|| panic!("nothing about {call:?}"));
        assert!(
            said.contains("Ryo 0.1") && said.contains("legacy/"),
            "{said}"
        );
    }
}

#[test]
fn a_command_of_a_later_version_is_not_there_yet() {
    for call in ["run", "test", "build", "migrate", "lsp"] {
        let said = said(&[call]).unwrap_or_else(|| panic!("nothing about {call}"));
        assert!(said.contains("not there yet"), "{said}");
        assert!(!said.contains("0.1"), "{said}");
    }
}

#[test]
fn the_commands_that_are_here_are_nothing_special() {
    for call in [
        &["check"][..],
        &["check", "--json"],
        &["fmt"],
        &["fmt", "app.ryo"],
        &["bogus"],
        &["--help"],
        &[],
    ] {
        assert_eq!(said(call), None, "{call:?}");
    }
}

#[test]
fn colours_are_for_terminals() {
    let set = Some(OsStr::new("1"));
    assert!(Color::Auto.decide(true, None));
    assert!(Color::Auto.decide(true, Some(OsStr::new(""))));
    assert!(!Color::Auto.decide(true, set));
    assert!(!Color::Auto.decide(false, None));
    assert!(Color::Always.decide(false, set));
    assert!(!Color::Never.decide(true, None));
    assert_eq!(Color::parse("sometimes"), None);
}
