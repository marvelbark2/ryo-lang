//! The program `ryo` as a process: arguments, exit codes, and which stream
//! gets what (§29.2).

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const TOML: &str = "[package]\nname = \"harbour\"\nedition = \"1\"\nkind = \"lib\"\n";

fn package(files: &[(&str, &str)]) -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("a temporary directory");
    for (path, text) in files {
        fs::write(directory.path().join(path), text).expect("write a file");
    }
    directory
}

fn ryo(directory: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ryo"))
        .args(arguments)
        .current_dir(directory)
        .env_remove("NO_COLOR")
        .output()
        .expect("the program starts")
}

/// The exit code, the output and the errors.
fn told(directory: &Path, arguments: &[&str]) -> (i32, String, String) {
    let output = ryo(directory, arguments);
    let text = |bytes| String::from_utf8(bytes).expect("UTF-8");
    let code = output.status.code().expect("no signal ended it");
    (code, text(output.stdout), text(output.stderr))
}

#[test]
fn check_ends_with_0_or_1() {
    let good = package(&[("ryo.toml", TOML), ("a.ryo", "fn a() -> int { 1 }\n")]);
    let (code, out, err) = told(good.path(), &["check"]);
    assert_eq!((code, out.as_str()), (0, ""), "{err}");
    let bad = package(&[("ryo.toml", TOML), ("a.ryo", "fn a() -> int { nowhere }\n")]);
    let (code, out, err) = told(bad.path(), &["check"]);
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(err.contains("a.ryo:1:17"), "{err}");
    assert!(!err.contains('\u{1b}'), "no terminal reads it: {err:?}");
    let (code, out, _) = told(bad.path(), &["check", "--json"]);
    assert_eq!(code, 1);
    assert!(out.starts_with("{\"format\":\"ryo-diagnostics\""), "{out}");
}

#[test]
fn fmt_rewrites_the_files_of_the_package() {
    let package = package(&[("ryo.toml", TOML), ("a.ryo", "fn a()->int{1}")]);
    let (code, out, err) = told(package.path(), &["fmt"]);
    assert_eq!((code, out.as_str()), (0, "a.ryo\n"), "{err}");
    let text = fs::read_to_string(package.path().join("a.ryo")).unwrap();
    assert_eq!(text, "fn a() -> int { 1 }\n");
    let (code, out, _) = told(package.path(), &["fmt"]);
    assert_eq!((code, out.as_str()), (0, ""));
}

#[test]
fn colour_is_there_if_asked_for() {
    let package = package(&[("ryo.toml", TOML), ("a.ryo", "fn a() -> int { nowhere }\n")]);
    for call in [["check", "--color=always"], ["--color=always", "check"]] {
        let (code, _, err) = told(package.path(), &call);
        assert_eq!(code, 1);
        assert!(err.contains('\u{1b}'), "{err:?}");
    }
}

#[test]
fn a_wrong_call_ends_with_2() {
    let package = package(&[("ryo.toml", TOML)]);
    for call in [
        &[][..],
        &["bogus"],
        &["check", "somewhere"],
        &["fmt", "--bogus"],
        &["check", "--color", "sometimes"],
        &["check", "--db"],
        &["check", "--frozen"],
        &["run"],
        &["run", "app.ryo"],
    ] {
        let (code, out, err) = told(package.path(), call);
        assert_eq!((code, out.as_str()), (2, ""), "{call:?}");
        assert!(!err.is_empty(), "{call:?}");
    }
    let (_, _, err) = told(package.path(), &["run", "app.ryo"]);
    assert!(err.contains("Ryo 0.1"), "{err}");
}

#[test]
fn help_and_version_are_output() {
    let package = package(&[]);
    for call in [&["--help"][..], &["--version"], &["check", "--help"]] {
        let (code, out, err) = told(package.path(), call);
        assert_eq!((code, err.as_str()), (0, ""), "{call:?}");
        assert!(!out.is_empty(), "{call:?}");
    }
}

#[test]
fn the_help_says_how_a_command_ends() {
    let package = package(&[]);
    for command in ["check", "fmt"] {
        let (_, out, _) = told(package.path(), &[command, "--help"]);
        let (_, ends) = out.split_once("Exit codes:").expect(&out);
        for code in ["\n  0  ", "\n  1  ", "\n  2  "] {
            assert!(ends.contains(code), "{command}: {out}");
        }
    }
    let (_, out, _) = told(package.path(), &["check", "--help"]);
    assert!(out.contains("then the output is empty"), "{out}");
}

#[test]
fn json_is_there_unless_the_package_cannot_be_read() {
    let good = package(&[("ryo.toml", TOML)]);
    let (code, out, _) = told(good.path(), &["check", "--json", "--frozen"]);
    assert_eq!(code, 2);
    assert!(out.starts_with("{\"format\":\"ryo-diagnostics\""), "{out}");
    let unreadable = package(&[]);
    fs::create_dir(unreadable.path().join("ryo.toml")).expect("create a directory");
    let (code, out, err) = told(unreadable.path(), &["check", "--json"]);
    assert_eq!((code, out.as_str()), (2, ""), "{err}");
    assert!(!err.is_empty());
}

/// Runs a command whose output, or whose errors, go into a pipe that nobody
/// reads any more. The other of the two is kept.
fn unread(directory: &Path, arguments: &[&str], errors: bool) -> Output {
    let (reader, writer) = std::io::pipe().expect("a pipe");
    // The program has not started yet, so it never sees a reader.
    drop(reader);
    let mut command = Command::new(env!("CARGO_BIN_EXE_ryo"));
    command.args(arguments).current_dir(directory);
    if errors {
        command.stdout(Stdio::piped()).stderr(writer);
    } else {
        command.stdout(writer).stderr(Stdio::piped());
    }
    command.output().expect("the program starts")
}

#[test]
fn a_reader_that_has_gone_away_is_no_crash() {
    let files = [("ryo.toml", TOML), ("a.ryo", "fn a()->int{1}")];
    for call in [&["check", "--json"][..], &["fmt"], &["--help"]] {
        let package = package(&files);
        let output = unread(package.path(), call, false);
        assert_eq!(output.status.code(), Some(2), "{call:?}: {output:?}");
        // Nobody is told, least of all by a panic.
        assert!(output.stderr.is_empty(), "{call:?}: {output:?}");
    }
    for call in [&["check"][..], &["fmt"], &["bogus"], &["run", "app.ryo"]] {
        let package = package(&files);
        let output = unread(package.path(), call, true);
        assert_eq!(output.status.code(), Some(2), "{call:?}: {output:?}");
    }
    // The files are laid out all the same.
    for errors in [false, true] {
        let package = package(&files);
        unread(package.path(), &["fmt"], errors);
        let text = fs::read_to_string(package.path().join("a.ryo")).unwrap();
        assert_eq!(text, "fn a() -> int { 1 }\n");
    }
}

#[cfg(unix)]
#[test]
fn an_argument_that_is_not_utf_8_is_no_crash() {
    use std::os::unix::ffi::OsStrExt;
    let package = package(&[("ryo.toml", TOML)]);
    let output = Command::new(env!("CARGO_BIN_EXE_ryo"))
        .arg("check")
        .arg(std::ffi::OsStr::from_bytes(b"\xff.ryo"))
        .current_dir(package.path())
        .output()
        .expect("the program starts");
    assert_eq!(output.status.code(), Some(2));
}

/// A message of the language server protocol as it goes over the pipe.
fn framed(body: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{body}", body.len())
}

#[test]
fn lsp_serves_an_editor_until_it_leaves() {
    let package = package(&[("ryo.toml", TOML)]);
    let talk = |messages: &[String]| {
        let mut server = Command::new(env!("CARGO_BIN_EXE_ryo"))
            .arg("lsp")
            .current_dir(package.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the program starts");
        let mut input = server.stdin.take().expect("a pipe");
        for one in messages {
            input.write_all(one.as_bytes()).expect("it reads");
        }
        drop(input);
        let output = server.wait_with_output().expect("it ends");
        let text = |bytes| String::from_utf8(bytes).expect("UTF-8");
        let code = output.status.code().expect("no signal ended it");
        (code, text(output.stdout), text(output.stderr))
    };
    let hello = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#;
    let leave = r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#;
    let exit = r#"{"jsonrpc":"2.0","method":"exit"}"#;
    let [hello, leave, exit] = [hello, leave, exit].map(framed);
    let (code, out, err) = talk(&[hello.clone(), leave, exit]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.starts_with("Content-Length: "), "{out}");
    assert!(out.contains(r#""documentSymbolProvider":true"#), "{out}");
    // Nothing but the protocol is on the standard output: each message is one line
    // behind its length.
    let mut rest = out.as_str();
    while !rest.is_empty() {
        let (header, body) = rest.split_once("\r\n\r\n").expect("a header");
        let length = header.strip_prefix("Content-Length: ").expect("a length");
        let (body, next) = body.split_at(length.parse().expect("a number"));
        assert!(body.starts_with('{') && body.ends_with('}'), "{out}");
        rest = next;
    }
    let (code, out, _) = talk(std::slice::from_ref(&hello));
    assert_eq!(code, 1, "{out}");
    let (code, out, err) = talk(&[hello, "no header\r\n\r\n".to_owned()]);
    assert_eq!(code, 2, "{out}");
    assert!(err.starts_with("ryo lsp: "), "{err}");
}
