//! The command `ryo deps` as a process (§25.5): its arguments, its exit
//! codes, and which stream gets what. The repositories are made by git in a
//! directory of the test, and nothing leaves the machine.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// What keeps the configuration of whoever runs the tests out, and gives
/// commits an author.
const ALONE: [(&str, &str); 6] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_AUTHOR_NAME", "Tester"),
    ("GIT_AUTHOR_EMAIL", "tester@example.test"),
    ("GIT_COMMITTER_NAME", "Tester"),
    ("GIT_COMMITTER_EMAIL", "tester@example.test"),
];

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("a file is in a directory")).expect("a directory");
    fs::write(path, text).expect("write a file");
}

/// Runs git, and fails without it.
fn git(directory: &Path, arguments: &[&str]) -> String {
    let output = Command::new("git")
        .args(arguments)
        .current_dir(directory)
        .env_remove("GIT_DIR")
        .envs(ALONE)
        .output()
        .expect("these tests need the program `git`");
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {arguments:?}: {errors}");
    String::from_utf8(output.stdout)
        .expect("UTF-8")
        .trim()
        .to_owned()
}

/// An application `harbour`, and repositories beside it.
struct Place(tempfile::TempDir);

impl Place {
    /// With two libraries, each at the tag `v1`, on both of which the
    /// application depends.
    fn with_two() -> Place {
        let place = Place(tempfile::tempdir().expect("a temporary directory"));
        place.commit("icons", 1);
        place.commit("forms", 1);
        place.depend_on(&[place.by_tag("icons"), place.by_tag("forms")].concat());
        write(
            &place.root().join("main.ryo"),
            "fn f() -> int { icons.one() + forms.one() }\n",
        );
        place
    }

    fn root(&self) -> PathBuf {
        self.0.path().join("harbour")
    }

    fn depend_on(&self, dependencies: &str) {
        let toml = format!(
            "[package]\nname = \"harbour\"\nedition = \"1\"\nkind = \"lib\"\n\n\
             [dependencies]\n{dependencies}\n"
        );
        write(&self.root().join("ryo.toml"), &toml);
    }

    fn by_tag(&self, name: &str) -> String {
        let at = self.0.path().join(name);
        format!(
            "{name} = {{ git = \"file://{}\", tag = \"v1\" }}\n",
            at.display()
        )
    }

    /// Commits a library that gives this number, and moves the tag there.
    fn commit(&self, name: &str, number: u32) -> String {
        let at = self.0.path().join(name);
        if !at.exists() {
            fs::create_dir_all(&at).expect("a directory");
            git(&at, &["init", "--quiet"]);
        }
        let toml = format!("[package]\nname = \"{name}\"\nedition = \"1\"\nkind = \"lib\"\n");
        write(&at.join("ryo.toml"), &toml);
        write(
            &at.join("main.ryo"),
            &format!("pub fn one() -> int {{ {number} }}\n"),
        );
        git(&at, &["add", "--all"]);
        git(&at, &["commit", "--quiet", "--message=x"]);
        git(&at, &["tag", "--force", "v1"]);
        git(&at, &["rev-parse", "HEAD"])
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ryo"));
        command
            .args(arguments)
            .current_dir(self.root())
            .envs(ALONE)
            .env_remove("NO_COLOR");
        command
    }

    /// The exit code and the errors. The output is empty, whatever happens.
    fn told(&self, arguments: &[&str]) -> (i32, String) {
        let output = self
            .command(arguments)
            .output()
            .expect("the program starts");
        assert!(output.stdout.is_empty(), "{arguments:?}: {output:?}");
        ended(&output)
    }

    fn lock(&self) -> Option<String> {
        fs::read_to_string(self.root().join("ryo.lock")).ok()
    }
}

fn ended(output: &Output) -> (i32, String) {
    let errors = String::from_utf8(output.stderr.clone()).expect("UTF-8");
    (output.status.code().expect("no signal ended it"), errors)
}

#[test]
fn what_is_fetched_can_be_checked() {
    let place = Place::with_two();
    let (code, err) = place.told(&["check"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("`ryo deps`"), "it says what to do: {err}");
    assert_eq!(place.lock(), None, "a check writes no lock");
    let (code, err) = place.told(&["deps"]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("2 packages"), "{err}");
    let (code, err) = place.told(&["check"]);
    assert_eq!(code, 0, "{err}");
    let lock = place.lock();
    assert_eq!(place.told(&["deps", "--frozen"]).0, 0);
    assert_eq!(place.lock(), lock);
}

/// The directory beside the application is there for both commands, and what is
/// changed in it is seen by the check.
#[test]
fn a_directory_beside_the_application_is_reached() {
    let place = Place::with_two();
    place.depend_on("icons = { path = \"../icons\" }");
    write(
        &place.root().join("main.ryo"),
        "fn f() -> int { icons.one() }\n",
    );
    assert_eq!(place.told(&["deps"]).0, 0);
    let (code, err) = place.told(&["check"]);
    assert_eq!(code, 0, "{err}");
    write(&place.0.path().join("icons/more.ryo"), "");
    let (code, err) = place.told(&["check"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("the contents of `../icons`"), "{err}");
    assert_eq!(err.matches("sha256:").count(), 2, "{err}");
}

/// Runs at once in one application do not hinder each other: whoever ends last
/// finds in `ryo.lock` what it was about to write.
#[test]
fn runs_at_once_all_end_well() {
    let place = Place::with_two();
    let runs = std::iter::repeat_with(|| {
        let mut command = place.command(&["deps"]);
        command.stdout(Stdio::null()).stderr(Stdio::piped());
        command.spawn().expect("the program starts")
    });
    let runs: Vec<_> = runs.take(4).collect();
    for run in runs {
        let output = run.wait_with_output().expect("it ends");
        let (code, err) = ended(&output);
        assert_eq!(code, 0, "{err}");
    }
    // Nobody leaves anything behind.
    for (directory, expected) in [
        ("", &[".ryo", "main.ryo", "ryo.lock", "ryo.toml"][..]),
        (".ryo", &[".gitignore", "deps"]),
    ] {
        let left = fs::read_dir(place.root().join(directory)).expect("a directory");
        let mut left: Vec<_> = left.map(|one| one.expect("an entry").file_name()).collect();
        left.sort();
        assert_eq!(left, expected);
    }
    assert_eq!(place.told(&["check"]).0, 0);
}

#[test]
fn update_can_be_given_twice() {
    let place = Place::with_two();
    assert_eq!(place.told(&["deps"]).0, 0);
    let commits = [place.commit("icons", 2), place.commit("forms", 2)];
    let has = |commit: &String| place.lock().is_some_and(|lock| lock.contains(commit));
    let (code, err) = place.told(&["deps"]);
    assert_eq!(code, 0, "{err}");
    assert!(!commits.iter().any(has), "nobody asked for the new ones");
    let (code, err) = place.told(&["deps", "--update", "icons"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(commits.each_ref().map(has), [true, false]);

    let place = Place::with_two();
    assert_eq!(place.told(&["deps"]).0, 0);
    let commits = [place.commit("icons", 2), place.commit("forms", 2)];
    let (code, err) = place.told(&["deps", "--update", "icons", "--update=forms"]);
    assert_eq!(code, 0, "{err}");
    let lock = place.lock().expect("there is a lock");
    for commit in &commits {
        assert!(lock.contains(commit) && err.contains(commit), "{err}");
    }
    assert_eq!(place.told(&["check"]).0, 0);
}

#[test]
fn what_is_refused_ends_with_1() {
    let place = Place::with_two();
    assert_eq!(place.told(&["deps", "--frozen"]).0, 1, "there is no lock");
    assert_eq!(place.lock(), None);
    // By a row of what is refused.
    place.depend_on("icons = { git = \"http://git.example/icons\", tag = \"v1\" }");
    let (code, err) = place.told(&["deps"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("ryo.toml:7"), "it says where: {err}");
    // A `ryo.toml` that cannot be used.
    place.depend_on("icons = { }");
    assert_eq!(place.told(&["deps"]).0, 1);
    // A lock that cannot be used.
    place.depend_on(&place.by_tag("icons"));
    write(&place.root().join("ryo.lock"), "version = 2\n");
    let (code, err) = place.told(&["deps"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("ryo.lock:1"), "{err}");
    assert_eq!(place.lock().as_deref(), Some("version = 2\n"));
}

#[test]
fn what_stops_it_ends_with_2() {
    let place = Place::with_two();
    // No git.
    let mut command = place.command(&["deps"]);
    let (code, err) = ended(
        &command
            .env("PATH", place.root())
            .output()
            .expect("it starts"),
    );
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("`git`"), "{err}");
    // No such tag.
    place.depend_on(&place.by_tag("icons").replace("v1", "v9"));
    let (code, err) = place.told(&["deps"]);
    assert_eq!(code, 2, "{err}");
    assert!(
        err.contains("refs/tags/v9"),
        "it shows what git says: {err}"
    );
    // The disk.
    place.depend_on(&place.by_tag("icons"));
    fs::create_dir(place.root().join("ryo.lock")).expect("a directory");
    assert_eq!(place.told(&["deps"]).0, 2);
}

#[test]
fn a_wrong_call_ends_with_2() {
    let place = Place::with_two();
    assert_eq!(
        place.told(&["deps", "--update", "icons"]).0,
        2,
        "there is no lock"
    );
    assert_eq!(place.told(&["deps"]).0, 0);
    let lock = place.lock();
    place.commit("icons", 2);
    for call in [
        &["deps", "--update", "icons", "--frozen"][..],
        &["deps", "--frozen", "--update=icons"],
        &["deps", "--update", "nobody"],
        &["deps", "--update", "icons", "--update", "nobody"],
        &["deps", "--update"],
        &["deps", "icons"],
        &["deps", "--bogus"],
        &["deps", "--json"],
        // It is about another file.
        &["check", "--frozen"],
    ] {
        let (code, err) = place.told(call);
        assert_eq!(code, 2, "{call:?}: {err}");
        assert!(!err.is_empty(), "{call:?}");
        assert_eq!(place.lock(), lock, "{call:?}");
    }
}

#[test]
fn the_help_says_how_it_ends() {
    let place = Place::with_two();
    let output = place
        .command(&["deps", "--help"])
        .output()
        .expect("the program starts");
    assert_eq!(ended(&output), (0, String::new()));
    let out = String::from_utf8(output.stdout).expect("UTF-8");
    let (_, ends) = out.split_once("Exit codes:").expect(&out);
    for code in ["\n  0  ", "\n  1  ", "\n  2  "] {
        assert!(ends.contains(code), "{out}");
    }
    for option in ["--update <NAME>", "--frozen"] {
        assert!(out.contains(option), "{out}");
    }
    let (_, err) = place.told(&["run"]);
    assert!(
        err.contains("`ryo check`, `ryo deps`, `ryo fmt` and `ryo lsp`"),
        "{err}"
    );
}

#[test]
fn colour_is_there_if_asked_for() {
    let place = Place::with_two();
    place.depend_on("icons = { }");
    for (call, colour) in [(&["deps"][..], false), (&["deps", "--color=always"], true)] {
        let (_, err) = place.told(call);
        assert_eq!(err.contains('\u{1b}'), colour, "{err:?}");
    }
}

/// Whoever reads its errors may go away. Then the lock stays as it was.
#[test]
fn a_reader_that_has_gone_away_is_no_crash() {
    let place = Place::with_two();
    let (reader, writer) = std::io::pipe().expect("a pipe");
    drop(reader);
    let mut command = place.command(&["deps"]);
    let output = command
        .stdout(Stdio::piped())
        .stderr(writer)
        .output()
        .expect("it starts");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(place.lock(), None);
    assert_eq!(place.told(&["deps"]).0, 0);
}
