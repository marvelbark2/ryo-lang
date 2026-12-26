//! `ryo deps` with repositories made by git, and with programs that only call
//! themselves so (§25.5). Nothing here leaves the machine: an address begins
//! with `file://`, or the configuration leads it to a port of this machine
//! where nobody listens, or no true git is asked for it.

use ryo_driver::check::{DiskLayer, FileLayer, check_at};
use ryo_driver::command::{Console, Exit};
use ryo_driver::deps::command::{Options, run_with};
use ryo_driver::deps::git::Git;
use ryo_driver::deps::{MAX_PACKAGES, contents_hash};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Variables that keep the configuration of whoever runs the tests out.
const ALONE: [(&str, &str); 2] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
];

const HEAD: &str = "# Written by `ryo deps`. Commit it, and do not edit it.\nversion = 1\n";

/// Runs git in a directory. Without git, or if it fails, the test fails.
fn git(directory: &Path, arguments: &[&str]) -> String {
    let output = Command::new("git")
        .args(arguments)
        .current_dir(directory)
        .env_remove("GIT_DIR")
        .envs(ALONE)
        .envs([
            ("GIT_AUTHOR_NAME", "Tester"),
            ("GIT_AUTHOR_EMAIL", "tester@example.test"),
            ("GIT_COMMITTER_NAME", "Tester"),
            ("GIT_COMMITTER_EMAIL", "tester@example.test"),
        ])
        .output()
        .expect("these tests need the program `git`");
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {arguments:?}: {errors}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// Git as `ryo deps` runs it, with nobody's configuration.
fn alone() -> Git {
    let mut git = Git::of_this_process();
    git.environment
        .extend(ALONE.map(|(name, value)| (name.into(), value.into())));
    git
}

/// A directory with repositories and an application.
struct Place {
    directory: tempfile::TempDir,
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn library(name: &str, dependencies: &str) -> String {
    format!(
        "[package]\nname = \"{name}\"\nedition = \"1\"\nkind = \"lib\"\n\n\
         [dependencies]\n{dependencies}\n"
    )
}

impl Place {
    fn new() -> Place {
        let place = Place {
            directory: tempfile::tempdir().unwrap(),
        };
        place.depend_on("");
        place
    }

    fn at(&self, path: &str) -> PathBuf {
        self.directory.path().join(path)
    }

    /// The root of the application.
    fn root(&self) -> PathBuf {
        self.at("harbour")
    }

    /// Writes the application's `ryo.toml`.
    fn depend_on(&self, dependencies: &str) {
        let toml = format!(
            "[package]\nname = \"harbour\"\nedition = \"1\"\n\n\
             [app]\norigin = \"env:ORIGIN\"\nsecret = \"env:SECRET\"\n\n\
             [dependencies]\n{dependencies}\n"
        );
        write(&self.root().join("ryo.toml"), toml);
    }

    /// Commits files to a repository, which is made if it is not there, and
    /// gives the id of the commit. What was in it before stays.
    fn commit(&self, repository: &str, files: &[(&str, &str)]) -> String {
        let at = self.at(repository);
        if !at.join(".git").exists() {
            fs::create_dir_all(&at).unwrap();
            git(&at, &["init", "--quiet", "--initial-branch=main"]);
        }
        for (path, text) in files {
            write(&at.join(path), text);
        }
        git(&at, &["add", "--all"]);
        git(&at, &["commit", "--quiet", "--allow-empty", "--message=x"]);
        git(&at, &["rev-parse", "HEAD"])
    }

    /// A repository with a library in it, at the tag `v1`.
    fn library(&self, name: &str) -> String {
        let main = "pub fn one() -> int { 1 }\n";
        let toml = library(name, "");
        let commit = self.commit(name, &[("ryo.toml", &toml), ("main.ryo", main)]);
        git(&self.at(name), &["tag", "v1"]);
        commit
    }

    fn address(&self, repository: &str) -> String {
        format!("file://{}", self.at(repository).display())
    }

    fn by_tag(&self, repository: &str, tag: &str) -> String {
        let address = self.address(repository);
        format!("{repository} = {{ git = \"{address}\", tag = \"{tag}\" }}\n")
    }

    fn by_rev(&self, repository: &str, rev: &str) -> String {
        let address = self.address(repository);
        format!("{repository} = {{ git = \"{address}\", rev = \"{rev}\" }}\n")
    }

    fn deps_with(&self, git: &Git, options: &Options) -> (Exit, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut console = Console {
            out: &mut out,
            err: &mut err,
            color: false,
        };
        let exit = run_with(&self.root(), options, git, &mut console).unwrap();
        assert!(out.is_empty(), "nothing was asked for");
        // Whatever happened, nothing half done is left.
        for (directory, expected) in [(".ryo", &[".gitignore", "deps"][..]), ("", &[])] {
            let entries = fs::read_dir(self.root().join(directory))
                .into_iter()
                .flatten();
            for one in entries.map(|one| one.unwrap().file_name().into_string().unwrap()) {
                let known = expected.contains(&one.as_str());
                let is_of_us = !directory.is_empty() || one.contains("lock-");
                assert!(known || !is_of_us, "{directory}/{one} is left");
            }
        }
        (exit, String::from_utf8(err).unwrap())
    }

    fn deps(&self) -> (Exit, String) {
        self.deps_with(&alone(), &Options::default())
    }

    #[track_caller]
    fn resolved(&self) -> String {
        let (exit, said) = self.deps();
        assert_eq!(exit, Exit::Good, "{said}");
        said
    }

    /// Runs `ryo deps` with a git that is not there.
    #[track_caller]
    fn needs_no_git(&self) -> String {
        let (exit, said) = self.deps_with(&no_git(), &Options::default());
        assert_eq!(exit, Exit::Good, "{said}");
        said
    }

    fn update(&self, names: &[&str]) -> (Exit, String) {
        let update = names.iter().map(|name| (*name).to_owned()).collect();
        self.deps_with(
            &alone(),
            &Options {
                update,
                frozen: false,
            },
        )
    }

    fn frozen(&self) -> (Exit, String) {
        let frozen = Options {
            frozen: true,
            ..Options::default()
        };
        self.deps_with(&alone(), &frozen)
    }

    fn lock(&self) -> Option<String> {
        fs::read_to_string(self.root().join("ryo.lock")).ok()
    }

    /// The value of a key in the entry of a package.
    #[track_caller]
    fn locked(&self, name: &str, key: &str) -> String {
        let lock = self.lock().expect("there is a lock");
        let start = lock.find(&format!("name = \"{name}\"\n")).expect(name);
        let entry = lock[start..].split("\n\n").next().unwrap();
        let line = entry
            .lines()
            .find_map(|line| line.strip_prefix(&format!("{key} = \"")));
        line.unwrap_or_else(|| panic!("no {key} in {entry}"))
            .trim_end_matches('"')
            .to_owned()
    }

    /// The directory of a stored copy.
    fn copy(&self, name: &str) -> PathBuf {
        let hash = self.locked(name, "hash");
        self.root()
            .join(".ryo/deps")
            .join(hash.strip_prefix("sha256:").unwrap())
    }

    /// The rules that a check reports, which changes no file.
    fn check(&self) -> Vec<&'static str> {
        let before = snapshot(self.directory.path());
        let root = self.root();
        let checked = check_at(&DiskLayer::new(&root), &root).unwrap();
        assert_eq!(
            snapshot(self.directory.path()),
            before,
            "a check changes nothing"
        );
        checked.diagnostics.iter().map(|one| one.rule()).collect()
    }
}

fn no_git() -> Git {
    let mut git = alone();
    git.program = "there-is-no-such-git".into();
    git
}

/// All files with their bytes, `.git` left out.
fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let layer = DiskLayer::new(root);
    let paths = layer
        .list(&mut |path| !path.ends_with(".git"))
        .unwrap()
        .into_iter();
    paths
        .map(|path| (path.clone(), layer.read(&path).unwrap()))
        .collect()
}

// ---------------------------------------------------------------------------
// The way it goes well.

#[test]
fn a_tag_is_fetched_and_locked_and_the_check_takes_it() {
    let place = Place::new();
    let commit = place.library("icons");
    place.depend_on(&place.by_tag("icons", "v1"));
    write(
        &place.root().join("main.ryo"),
        "fn f() -> int { icons.one() }\n",
    );
    assert_eq!(place.check(), ["R-25.5-2"]);
    let said = place.resolved();
    assert!(
        said.contains("fetching") && said.contains(&place.address("icons")),
        "{said}"
    );
    assert!(said.contains(&commit), "{said}");

    let hash = contents_hash(&DiskLayer::new(place.at("icons"))).unwrap();
    let expected = format!(
        "{HEAD}\n[[package]]\nname = \"icons\"\ngit = \"{}\"\ntag = \"v1\"\n\
         revision = \"{commit}\"\nhash = \"sha256:{hash}\"\n",
        place.address("icons")
    );
    assert_eq!(place.lock().unwrap(), expected);
    let copy = place.root().join(format!(".ryo/deps/{hash}"));
    let mut files: Vec<String> = snapshot(&copy).into_keys().collect();
    files.sort();
    assert_eq!(files, ["main.ryo", "ryo.toml"]);
    assert_eq!(
        fs::read_to_string(place.root().join(".ryo/.gitignore")).unwrap(),
        "*\n"
    );
    assert_eq!(place.check(), [""; 0]);

    // A second time there is nothing to fetch, and nothing to write.
    let changed = |path: &str| {
        fs::metadata(place.root().join(path))
            .unwrap()
            .modified()
            .unwrap()
    };
    let before = changed("ryo.lock");
    let said = place.needs_no_git();
    assert!(
        said.contains("as it was") && !said.contains("fetching"),
        "{said}"
    );
    assert_eq!(changed("ryo.lock"), before);
    assert_eq!(place.frozen().0, Exit::Good);
}

#[test]
fn a_tag_that_moved_changes_nothing_until_somebody_asks() {
    let place = Place::new();
    let first = place.library("icons");
    place.depend_on(&place.by_tag("icons", "v1"));
    place.resolved();
    let lock = place.lock();
    let second = place.commit("icons", &[("main.ryo", "pub fn one() -> int { 2 }\n")]);
    git(&place.at("icons"), &["tag", "--force", "v1"]);

    place.needs_no_git();
    // Even without a copy it is the locked commit that comes, although no
    // name leads to it any more.
    git(
        &place.at("icons"),
        &["checkout", "--quiet", "--orphan", "new"],
    );
    git(
        &place.at("icons"),
        &["branch", "--delete", "--force", "main"],
    );
    fs::remove_dir_all(place.root().join(".ryo")).unwrap();
    place.resolved();
    assert_eq!(place.lock(), lock);
    let text = fs::read_to_string(place.copy("icons").join("main.ryo")).unwrap();
    assert!(text.contains("{ 1 }"), "{text}");

    let old = place.copy("icons");
    let (exit, said) = place.update(&["icons"]);
    assert_eq!(exit, Exit::Good, "{said}");
    assert!(said.contains(&first) && said.contains(&second), "{said}");
    assert_eq!(place.locked("icons", "revision"), second);
    assert_eq!(place.check(), [""; 0]);
    assert!(old.is_dir(), "the old copy stays");
    // Asked again, it is as before.
    let (exit, said) = place.update(&["icons"]);
    assert_eq!(exit, Exit::Good);
    assert!(
        said.contains("as before") && said.contains("as it was"),
        "{said}"
    );
}

/// The id is that of the commit, not that of the tag. An old server gives a
/// commit only by a name that leads to it.
#[test]
fn an_annotated_tag_leads_to_its_commit() {
    let place = Place::new();
    let commit = place.library("icons");
    let at = place.at("icons");
    git(&at, &["tag", "--annotate", "--message=x", "v2"]);
    let tag = git(&at, &["rev-parse", "refs/tags/v2"]);
    assert_ne!(tag, commit);
    place.depend_on(&place.by_tag("icons", "v2"));
    place.resolved();
    assert_eq!(place.locked("icons", "revision"), commit);
    let lock = place.lock();

    let mut old = alone();
    let version = |one: &mut String| one.starts_with("protocol.version=");
    *old.settings
        .iter_mut()
        .find_map(|one| version(one).then_some(one))
        .unwrap() = "protocol.version=0".to_owned();
    fs::remove_dir_all(place.root().join(".ryo")).unwrap();
    // The tip of a branch is given in any case. This one is only behind a tag.
    place.commit("icons", &[("new", "")]);
    let (exit, said) = place.deps_with(&old, &Options::default());
    assert_eq!(exit, Exit::Good, "{said}");
    assert_eq!(place.lock(), lock);
    assert_eq!(place.check(), [""; 0]);

    // If the tag leads elsewhere by now, that is said, and nothing is taken.
    git(&at, &["tag", "--force", "--annotate", "--message=y", "v2"]);
    git(&at, &["tag", "--delete", "v1"]);
    fs::remove_dir_all(place.root().join(".ryo")).unwrap();
    let (exit, said) = place.deps_with(&old, &Options::default());
    assert_eq!(exit, Exit::Failed, "{said}");
    assert!(
        said.contains(&commit) && said.contains("another one by now"),
        "{said}"
    );
    assert_eq!(place.lock(), lock);
    // Nor if there is none any more.
    git(&at, &["update-ref", "refs/kept/v2", "refs/tags/v2"]);
    git(&at, &["tag", "--delete", "v2"]);
    let (exit, said) = place.deps_with(&old, &Options::default());
    assert_eq!(exit, Exit::Failed, "{said}");
    assert!(
        said.contains(&commit) && said.contains("cannot be fetched"),
        "{said}"
    );
    assert_eq!(place.lock(), lock);

    // The id of the tag object is no revision.
    place.depend_on(&place.by_rev("icons", &tag));
    let (exit, said) = place.deps();
    assert_eq!(exit, Exit::Refused, "{said}");
    assert!(said.contains("DEP0007"), "{said}");
}

#[test]
fn any_commit_can_be_a_rev() {
    let place = Place::new();
    let first = place.library("icons");
    git(&place.at("icons"), &["tag", "--delete", "v1"]);
    place.commit("icons", &[("main.ryo", "pub fn one() -> int { 2 }\n")]);
    place.depend_on(&place.by_rev("icons", &first));
    place.resolved();
    assert_eq!(place.locked("icons", "rev"), first);
    assert_eq!(place.locked("icons", "revision"), first);
    let text = fs::read_to_string(place.copy("icons").join("main.ryo")).unwrap();
    assert!(text.contains("{ 1 }"), "{text}");
    assert_eq!(place.check(), [""; 0]);

    for (rev, exit) in [
        (&"0".repeat(40)[..], Exit::Failed),
        (&first[..7], Exit::Refused),
    ] {
        let lock = place.lock();
        place.depend_on(&place.by_rev("icons", rev));
        assert_eq!(place.deps().0, exit, "{rev}");
        assert_eq!(place.lock(), lock);
    }
}

/// Only the whole name of the tag counts, not that of a branch or the end of
/// another one.
#[test]
fn a_tag_is_no_branch() {
    let place = Place::new();
    place.library("icons");
    let at = place.at("icons");
    git(&at, &["branch", "v2"]);
    git(&at, &["tag", "x/v3"]);
    let tree = git(&at, &["rev-parse", "HEAD^{tree}"]);
    git(&at, &["tag", "tree", &tree]);
    for tag in ["v2", "v3"] {
        place.depend_on(&place.by_tag("icons", tag));
        let (exit, said) = place.deps();
        assert_eq!(exit, Exit::Failed, "{said}");
        assert!(
            said.contains(&format!("refs/tags/{tag}")),
            "git says why: {said}"
        );
    }
    place.depend_on(&place.by_tag("icons", "tree"));
    let (exit, said) = place.deps();
    assert_eq!(exit, Exit::Refused, "{said}");
    assert!(said.contains("DEP0007"), "{said}");
    assert_eq!(place.lock(), None);
}

// ---------------------------------------------------------------------------
// What is in a repository.

#[test]
fn what_is_no_file_is_refused_by_its_path() {
    let place = Place::new();
    place.library("icons");
    let at = place.at("icons");
    let toml = git(&at, &["rev-parse", "HEAD:ryo.toml"]);
    let head = git(&at, &["rev-parse", "HEAD"]);
    for (kind, path) in [("120000", "a/link"), ("160000", "a/module")] {
        let id = if kind == "160000" { &head } else { &toml };
        git(
            &at,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("{kind},{id},{path}"),
            ],
        );
        git(&at, &["commit", "--quiet", "--message=x"]);
        git(&at, &["tag", "--force", "v2"]);
        place.depend_on(&place.by_tag("icons", "v2"));
        let (exit, said) = place.deps();
        assert_eq!(exit, Exit::Refused, "{said}");
        assert!(said.contains("DEP0014") && said.contains(path), "{said}");
        git(&at, &["reset", "--quiet", "--hard", "HEAD~1"]);
    }
    assert_eq!(place.lock(), None);
    assert!(
        fs::read_dir(place.root().join(".ryo/deps"))
            .unwrap()
            .next()
            .is_none()
    );
}

/// A system that cannot hold both directories would mix them up, though git
/// has no trouble with them.
#[test]
fn directories_that_differ_only_in_case_are_refused() {
    let place = Place::new();
    place.library("icons");
    let at = place.at("icons");
    let blob = git(&at, &["rev-parse", "HEAD:main.ryo"]);
    let add = |path: &str| {
        let what = format!("100644,{blob},{path}");
        git(&at, &["update-index", "--add", "--cacheinfo", &what]);
        git(&at, &["commit", "--quiet", "--message=x"]);
        git(&at, &["tag", "--force", "v2"]);
    };
    place.depend_on(&place.by_tag("icons", "v2"));
    add("set/A/x");
    add("set/A/y");
    place.resolved();
    let lock = place.lock();
    add("set/a/z");
    let (exit, said) = place.update(&["icons"]);
    assert_eq!(exit, Exit::Refused, "{said}");
    assert!(said.contains("DEP0014"), "{said}");
    assert!(
        said.contains("`set/a/z`") && said.contains("`set/A`"),
        "{said}"
    );
    assert_eq!(place.lock(), lock);
}

/// The files are those of the commit, whatever the attributes would make of
/// them.
#[test]
fn attributes_and_filters_change_nothing() {
    let place = Place::new();
    let toml = library("icons", "");
    let attributes = "*.ryo text eol=crlf\nkeep.txt export-subst\nleft-out export-ignore\n\
                      *.txt filter=shout\n* ident\n";
    let id = "$Id$ $Format:%H$\n";
    place.commit(
        "icons",
        &[
            ("ryo.toml", &toml),
            (".gitattributes", attributes),
            ("main.ryo", "pub fn one() -> int { 1 }\n"),
            ("keep.txt", id),
            ("left-out", "here"),
        ],
    );
    git(&place.at("icons"), &["tag", "v1"]);
    let configuration = place.at("configuration");
    write(
        &configuration,
        "[filter \"shout\"]\n\tsmudge = tr a-z A-Z\n\trequired = true\n",
    );
    let mut git = alone();
    git.environment
        .push(("GIT_CONFIG_GLOBAL".into(), configuration.into()));
    place.depend_on(&place.by_tag("icons", "v1"));
    let (exit, said) = place.deps_with(&git, &Options::default());
    assert_eq!(exit, Exit::Good, "{said}");
    let files = snapshot(&place.copy("icons"));
    assert_eq!(files["main.ryo"], b"pub fn one() -> int { 1 }\n");
    assert_eq!(files["keep.txt"], id.as_bytes());
    assert_eq!(files["left-out"], b"here");
    assert_eq!(files.len(), 5);
}

#[test]
fn what_does_not_count_is_not_stored() {
    let place = Place::new();
    let files = [
        ("ryo.toml", &*library("icons", "")),
        (".DS_Store", "x"),
        ("a/.DS_Store", "x"),
        (".ryo/deps/x/main.ryo", "x"),
        ("a/b.txt", "x"),
    ];
    place.commit("icons", &files);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script = place.at("icons/a/run.sh");
        write(&script, "#!/bin/sh\n");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        place.commit("icons", &[]);
    }
    git(&place.at("icons"), &["tag", "v1"]);
    place.depend_on(&place.by_tag("icons", "v1"));
    place.resolved();
    let copy = place.copy("icons");
    let stored: Vec<String> = snapshot(&copy)
        .into_keys()
        .filter(|one| !one.ends_with(".sh"))
        .collect();
    assert_eq!(stored, ["a/b.txt", "ryo.toml"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(copy.join("a/run.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0, "{mode:o}");
    }
}

/// More than any pipe holds, in many files and in one.
#[test]
fn many_files_and_a_large_one_come_whole() {
    let place = Place::new();
    let toml = library("icons", "");
    let large = "0123456789abcdef".repeat(200_000);
    let many: Vec<(String, String)> = (0..1500)
        .map(|nth| (format!("many/{nth}.txt"), format!("{nth}\n").repeat(nth)))
        .collect();
    let mut files: Vec<(&str, &str)> = many.iter().map(|(path, text)| (&**path, &**text)).collect();
    files.extend([("ryo.toml", &*toml), ("large", &large), ("empty", "")]);
    place.commit("icons", &files);
    git(&place.at("icons"), &["tag", "v1"]);
    place.depend_on(&place.by_tag("icons", "v1"));
    place.resolved();
    let hash = contents_hash(&DiskLayer::new(place.at("icons"))).unwrap();
    assert_eq!(place.locked("icons", "hash"), format!("sha256:{hash}"));
    assert_eq!(place.check(), [""; 0]);
}

/// A package without a `ryo.toml`, an application, and one that names a
/// place on this machine.
#[test]
fn a_package_that_is_none_is_refused() {
    for (toml, code) in [
        (None, "CFG0009"),
        (Some(library("icons", "").replace("lib", "app")), "DEP0019"),
        (Some(library("icons", "x = { path = \"../x\" }")), "DEP0006"),
        (
            Some(library(
                "icons",
                "x = { git = \"file:///x\", tag = \"v1\" }",
            )),
            "DEP0006",
        ),
        (Some(library("harbour", "")), "DEP0020"),
        (
            Some(library("icons", "").replace("name = \"icons\"\n", "")),
            "CFG0",
        ),
        (Some(library("icons", "x = { }")), "CFG0"),
    ] {
        let place = Place::new();
        let toml = toml.unwrap_or_default();
        let file = if toml.is_empty() { "other" } else { "ryo.toml" };
        place.commit("icons", &[(file, &toml)]);
        git(&place.at("icons"), &["tag", "v1"]);
        place.depend_on(&place.by_tag("icons", "v1"));
        let (exit, said) = place.deps();
        assert_eq!(exit, Exit::Refused, "{code}: {said}");
        assert!(said.contains(code), "{code}: {said}");
        assert_eq!(place.lock(), None);
    }
}

// ---------------------------------------------------------------------------
// The user's machine.

/// A program for the shell.
///
/// Another process writes it. If this one did, a program that another test
/// starts at that moment would inherit the open file for an instant, and the
/// system runs no program that somebody has open for writing.
#[cfg(unix)]
fn script(path: &Path, text: &str) -> OsString {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let written = Command::new("sh")
        .args(["-c", "printf %s \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .arg(format!("#!/bin/sh\n{text}"))
        .status();
    assert!(written.unwrap().success());
    path.into()
}

/// Neither a hook of a template nor one of the user's directory of hooks runs.
#[cfg(unix)]
#[test]
fn no_hook_runs() {
    let place = Place::new();
    place.library("icons");
    let witness = place.at("witness");
    let touch = format!("touch '{}'\n", witness.display());
    for directory in ["template/hooks", "hooks"] {
        for hook in [
            "reference-transaction",
            "post-checkout",
            "pre-auto-gc",
            "post-update",
        ] {
            script(&place.at(directory).join(hook), &touch);
        }
    }
    let configuration = place.at("configuration");
    let text = format!(
        "[init]\n\ttemplateDir = {}\n[core]\n\thooksPath = {}\n",
        place.at("template").display(),
        place.at("hooks").display()
    );
    write(&configuration, text);
    let mut git_of_the_user = alone();
    let global = ("GIT_CONFIG_GLOBAL".into(), configuration.clone().into());
    git_of_the_user.environment.push(global);
    place.depend_on(&place.by_tag("icons", "v1"));
    let (exit, said) = place.deps_with(&git_of_the_user, &Options::default());
    assert_eq!(exit, Exit::Good, "{said}");
    assert!(!witness.exists(), "a hook ran");

    // It would have run for whoever does not take care.
    let bare = place.at("bare");
    let mut careless = Command::new("git");
    careless
        .args(["clone", "--quiet", "--bare"])
        .arg(place.at("icons"))
        .arg(&bare);
    careless
        .env("GIT_CONFIG_GLOBAL", &configuration)
        .env("GIT_CONFIG_NOSYSTEM", "1");
    assert!(careless.status().unwrap().success());
    assert!(witness.exists(), "this test shows nothing");
}

/// What this process inherited does not lead git to another repository.
#[test]
fn inherited_variables_lead_nowhere() {
    let place = Place::new();
    let commit = place.library("icons");
    place.commit("mine", &[("a", "b")]);
    let mine = place.at("mine/.git");
    let count = |at: &Path| {
        let layer = DiskLayer::new(at);
        layer.list(&mut |_| true).unwrap().len()
    };
    let before = count(&mine);
    let mut led = alone();
    let lead = |name: &str, value: &OsStr| (name.into(), value.to_owned());
    led.environment.extend([
        lead("GIT_DIR", mine.as_os_str()),
        lead("GIT_WORK_TREE", place.at("mine").as_os_str()),
        lead("GIT_OBJECT_DIRECTORY", mine.join("objects").as_os_str()),
        lead("GIT_COMMON_DIR", mine.as_os_str()),
        lead("GIT_INDEX_FILE", mine.join("index").as_os_str()),
        lead("GIT_NAMESPACE", OsStr::new("elsewhere")),
        lead("GIT_CONFIG_COUNT", OsStr::new("1")),
        lead("GIT_CONFIG_KEY_0", OsStr::new("protocol.file.allow")),
        lead("GIT_CONFIG_VALUE_0", OsStr::new("never")),
        lead("GIT_ALLOW_PROTOCOL", OsStr::new("none")),
    ]);
    place.depend_on(&place.by_tag("icons", "v1"));
    let (exit, said) = place.deps_with(&led, &Options::default());
    assert_eq!(exit, Exit::Good, "{said}");
    assert_eq!(place.locked("icons", "revision"), commit);
    assert_eq!(count(&mine), before, "nothing went there");
}

/// What a program that is run as git is given.
#[cfg(unix)]
#[test]
fn git_is_told_everything_on_each_call() {
    let place = Place::new();
    let log = place.at("log");
    let text = format!(
        "{{ echo \"== $*\"; env | sort; if read line; then echo \"stdin\"; fi; }} >> '{}'\nexit 1\n",
        log.display()
    );
    let told = |source: &str, allowed: &str| {
        let _ = fs::remove_file(&log);
        let mut git = alone();
        git.program = script(&place.at("git"), &text);
        git.environment.extend([
            ("GIT_TRACE".into(), "1".into()),
            ("GIT_DIR".into(), "elsewhere".into()),
            ("GIT_OBJECT_DIRECTORY".into(), "elsewhere".into()),
            ("GIT_ASKPASS".into(), "ask".into()),
            ("GIT_SSL_CAINFO".into(), "kept".into()),
            ("GIT_SSH".into(), "gone".into()),
            ("LC_ALL".into(), "de_DE.UTF-8".into()),
        ]);
        place.depend_on(&format!("a = {{ {source} }}"));
        let (exit, _) = place.deps_with(&git, &Options::default());
        assert_eq!(exit, Exit::Failed);
        let log = fs::read_to_string(&log).unwrap();
        for line in [
            &format!("GIT_ALLOW_PROTOCOL={allowed}")[..],
            "GIT_TERMINAL_PROMPT=0",
            "GIT_ASKPASS=",
            "GIT_SSH_COMMAND=ssh -oBatchMode=yes -oConnectTimeout=20",
            "GIT_NO_REPLACE_OBJECTS=1",
            "GIT_CONFIG_GLOBAL=/dev/null",
            "GIT_CONFIG_NOSYSTEM=1",
            "GIT_SSL_CAINFO=kept",
            "LC_ALL=C",
        ] {
            assert!(log.lines().any(|one| one == line), "{line}: {log}");
        }
        for gone in ["GIT_TRACE", "GIT_SSH=", "elsewhere", "\nstdin\n"] {
            assert!(!log.contains(gone), "{gone}: {log}");
        }
        let first = log.lines().next().unwrap().to_owned();
        assert!(
            first.starts_with("== -c core.hooksPath=/dev/null "),
            "{first}"
        );
        let made = first.contains(" init --quiet --bare --template= --object-format=sha1 /");
        assert!(made, "{first}");
    };
    told("git = \"file:///nowhere\", tag = \"v1\"", "file");
    told(
        "git = \"https://git.example/a.git\", tag = \"v1\"",
        "https:ssh",
    );
    told("git = \"me@git.example:a.git\", tag = \"v1\"", "https:ssh");
}

/// Each call, word for word.
#[cfg(unix)]
#[test]
fn the_calls_of_git() {
    let place = Place::new();
    let commit = place.library("icons");
    let log = place.at("log");
    let mut git = alone();
    let text = format!("echo \"$*\" >> '{}'\nexec git \"$@\"\n", log.display());
    git.program = script(&place.at("git"), &text);
    place.depend_on(&place.by_tag("icons", "v1"));
    let (exit, said) = place.deps_with(&git, &Options::default());
    assert_eq!(exit, Exit::Good, "{said}");
    let log = fs::read_to_string(log).unwrap();
    // The first makes a directory, and the others are about that one.
    let first = log.lines().next().expect("a call");
    let made = first.rsplit_once(' ').expect(first).1;
    assert!(made.starts_with('/'), "{first}");
    let log = log.replace(made, "MADE");
    let calls = log.lines().map(|line| {
        let (before, command) = line.split_once(" http.lowSpeedTime=30 ").expect(line);
        let before = before.strip_suffix("-c").expect(line);
        for setting in [
            "core.hooksPath=/dev/null",
            "core.fsmonitor=false",
            "gc.auto=0",
            "maintenance.auto=false",
            "fetch.fsckObjects=true",
            "fetch.recurseSubmodules=false",
            "credential.interactive=false",
            "protocol.version=2",
            "http.lowSpeedLimit=1000",
        ] {
            assert!(
                before.contains(&format!("-c {setting} ")),
                "{setting}: {before}"
            );
        }
        let repository = before.split_once("-c ").expect(line).0;
        format!("{repository}{command}")
    });
    let address = place.address("icons");
    let expected = [
        "init --quiet --bare --template= --object-format=sha1 MADE".to_owned(),
        format!(
            "--git-dir=MADE fetch --quiet --depth=1 --no-tags --no-recurse-submodules -- \
             {address} +refs/tags/v1:refs/ryo/pin"
        ),
        "--git-dir=MADE rev-parse --verify --quiet --end-of-options refs/ryo/pin^{commit}"
            .to_owned(),
        format!("--git-dir=MADE ls-tree -r -l -z --full-tree {commit}"),
        "--git-dir=MADE cat-file --batch".to_owned(),
    ];
    assert_eq!(calls.collect::<Vec<String>>(), expected);
}

/// A git that never ends is stopped, and so is one that never stops writing.
/// Nobody waits for a helper that has the pipe.
#[cfg(unix)]
#[test]
fn a_git_that_does_not_end_is_stopped() {
    let place = Place::new();
    place.library("icons");
    place.depend_on(&place.by_tag("icons", "v1"));
    let instead_of = |call: &str, what: &str| {
        format!("case \"$*\" in *\"{call}\"*) {what};; esac\nexec git \"$@\"\n")
    };
    for (text, expected) in [
        ("exec sleep 60\n".to_owned(), "stopped after"),
        ("sleep 60 &\nwait\n".to_owned(), "stopped after"),
        (instead_of(" fetch ", "exec sleep 60"), "stopped after"),
        (instead_of("cat-file", "exec sleep 60"), "stopped after"),
        (instead_of("cat-file", "exec cat"), "it has no file"),
        (instead_of("cat-file", "exit 3"), "exit status: 3"),
        (
            instead_of(
                "cat-file",
                "read id; echo \"$id blob 26\"; printf '%027d\\n' 0; exec cat",
            ),
            "is longer than it said",
        ),
        (instead_of("cat-file", "exec yes >&2"), "bytes of errors"),
        (
            instead_of(" fetch ", "yes 'error: last words' >&2"),
            "bytes of errors",
        ),
        (instead_of("ls-tree", "exec yes"), "more than is taken"),
        (instead_of("ls-tree", "echo no list; exit 0"), "no list"),
        (instead_of("ls-tree", "exit 0"), "CFG0009"),
        (instead_of("rev-parse", "exec yes"), "more than is taken"),
        (
            instead_of("rev-parse", "echo HEAD; exit 0"),
            "something else",
        ),
        (
            instead_of(
                " fetch ",
                "echo nothing to say; echo 'fatal: why' >&2; exit 7",
            ),
            "fatal: why",
        ),
        // What is read late is not lost.
        (
            instead_of(" fetch ", "(sleep 0.6; echo 'fatal: at last' >&2) & exit 7"),
            "fatal: at last",
        ),
    ] {
        let mut git = alone();
        git.program = script(&place.at("git"), &text);
        // The others end by themselves, however slow this machine is.
        if expected == "stopped after" {
            git.limits.call = Duration::from_millis(1500);
        }
        git.limits.listing = 64 << 10;
        let started = Instant::now();
        let (exit, said) = place.deps_with(&git, &Options::default());
        let expected_exit = if expected == "CFG0009" {
            Exit::Refused
        } else {
            Exit::Failed
        };
        assert_eq!(exit, expected_exit, "{text}: {said}");
        assert!(said.contains(expected), "{text}: {said}");
        assert!(started.elapsed() < Duration::from_secs(30), "{text}");
        assert_eq!(place.lock(), None);
    }
    // And one that is not there at all.
    let (exit, said) = place.deps_with(&no_git(), &Options::default());
    assert_eq!(exit, Exit::Failed);
    assert!(said.contains("there-is-no-such-git"), "{said}");
}

/// A server that sends for ever is stopped by what is on the disk by then, and
/// long before its time is over.
#[cfg(unix)]
#[test]
fn what_is_fetched_is_weighed_while_it_comes() {
    let place = Place::new();
    place.depend_on(&place.by_tag("icons", "v1"));
    let mut git = alone();
    let text = "for last; do :; done\n\
                case \"$*\" in *\" fetch \"*) ;; *) mkdir -p \"$last\"; exit;; esac\n\
                head -c 300000 /dev/zero > \"${1#--git-dir=}/pack\"\nexec sleep 60\n";
    git.program = script(&place.at("git"), text);
    git.limits.fetched = 200_000;
    git.limits.call = Duration::from_secs(20);
    let (exit, said) = place.deps_with(&git, &Options::default());
    assert_eq!(exit, Exit::Failed, "{said}");
    assert!(said.contains("more than 200000 bytes"), "{said}");
}

/// Where nobody answers in time, there is no use in asking for the tag too.
#[cfg(unix)]
#[test]
fn a_server_that_does_not_answer_is_asked_once() {
    let place = Place::new();
    place.library("icons");
    place.depend_on(&place.by_tag("icons", "v1"));
    place.resolved();
    let lock = place.lock();
    fs::remove_dir_all(place.root().join(".ryo")).unwrap();
    let asked = |what: &str, time: Duration| {
        let log = place.at("log");
        let _ = fs::remove_file(&log);
        let mut git = alone();
        let text = format!(
            "case \"$*\" in *\" fetch \"*) echo >> '{}';; *) exit;; esac\n\
             case \"$*\" in {what};; esac\n",
            log.display()
        );
        git.program = script(&place.at("git"), &text);
        git.limits.call = time;
        let (exit, said) = place.deps_with(&git, &Options::default());
        assert_eq!(exit, Exit::Failed, "{said}");
        assert_eq!(place.lock(), lock);
        (fs::read_to_string(&log).unwrap().lines().count(), said)
    };
    // The time is enough for the calls before this one on a slow machine too.
    let short = Duration::from_secs(4);
    let (times, said) = asked("*) exec sleep 60", short);
    assert_eq!(times, 1, "{said}");
    assert!(said.contains("stopped after"), "{said}");
    // One that says no may still give the tag, or not answer that time.
    let no = "*) echo 'fatal: no' >&2; exit 128";
    let (times, said) = asked(&format!("*refs/tags*) exec sleep 60;; {no}"), short);
    assert_eq!(times, 2, "{said}");
    assert!(said.contains("stopped after"), "{said}");
    assert!(!said.contains("the tag `v1` cannot"), "{said}");
    let (times, said) = asked(no, Duration::from_secs(120));
    assert_eq!(times, 2, "{said}");
    assert!(said.contains("the tag `v1` cannot be fetched"), "{said}");
}

#[test]
fn a_repository_that_is_too_large_is_not_fetched() {
    let place = Place::new();
    place.library("icons");
    // It cannot be made smaller.
    let mut state = 1u64;
    let noise = std::iter::repeat_with(|| {
        state = state.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
        char::from(b' ' + u8::try_from(state >> 58).unwrap())
    });
    let noise: String = noise.take(400_000).collect();
    place.commit("icons", &[("noise", &noise)]);
    git(&place.at("icons"), &["tag", "v2"]);
    place.depend_on(&place.by_tag("icons", "v2"));
    let mut git = alone();
    git.limits.fetched = 200_000;
    let (exit, said) = place.deps_with(&git, &Options::default());
    assert_eq!(exit, Exit::Failed, "{said}");
    assert!(said.contains("more than 200000 bytes"), "{said}");
    place.resolved();
}

/// A package that is refused has cost as much as one that is taken, so that
/// nobody can keep this going with ever more of them.
#[cfg(unix)]
#[test]
fn what_is_refused_counts_as_fetched() {
    let place = Place::new();
    let many = MAX_PACKAGES + 3;
    let many =
        (0..many).map(|nth| format!("a{nth} = {{ git = \"file:///a/{nth}\", tag = \"v\" }}\n"));
    place.depend_on(&many.collect::<String>());
    // Each has one commit without a file, so that there is no package in it.
    let text = format!(
        "case \"$*\" in *rev-parse*) echo {};; esac\n",
        "0".repeat(40)
    );
    let mut git = alone();
    git.program = script(&place.at("git"), &text);
    let (exit, said) = place.deps_with(&git, &Options::default());
    assert_eq!(exit, Exit::Refused, "{said}");
    let count = |what: &str| said.matches(what).count();
    assert_eq!(count("fetching `file:///a/"), MAX_PACKAGES);
    assert_eq!(count("[CFG0009]"), MAX_PACKAGES);
    assert_eq!(count("[DEP0016]"), 3);
}

#[cfg(unix)]
#[test]
fn a_link_in_place_of_the_store_stops_it() {
    let place = Place::new();
    place.library("icons");
    place.depend_on(&place.by_tag("icons", "v1"));
    fs::create_dir(place.at("elsewhere")).unwrap();
    std::os::unix::fs::symlink(place.at("elsewhere"), place.root().join(".ryo")).unwrap();
    let (exit, said) = place.deps();
    assert_eq!(exit, Exit::Failed, "{said}");
    assert!(said.contains("link"), "{said}");
    assert!(
        fs::read_dir(place.at("elsewhere"))
            .unwrap()
            .next()
            .is_none()
    );
}

/// The same if the link comes while git is at work, whatever git makes of it.
#[cfg(unix)]
#[test]
fn a_link_that_comes_in_between_stops_it() {
    let at_the_files = |moved: &str| {
        format!(
            "case \"$*\" in *cat-file*) swap; shift; \
             exec git --git-dir=$(echo {moved}/new-*/git) \"$@\";; esac\nexec git \"$@\"\n"
        )
    };
    let behind = |call: &str| {
        format!("git \"$@\"; code=$?; case \"$*\" in *\"{call}\"*) swap;; esac; exit $code\n")
    };
    let while_it_writes = "case \"$*\" in *cat-file*) swap;; esac\nexec git \"$@\"\n";
    for (what, text) in [
        (".ryo", at_the_files("\"$root/moved\"")),
        (".ryo", behind("init ")),
        (".ryo", behind(" fetch ")),
        (".ryo", behind(" rev-parse ")),
        (".ryo", behind(" ls-tree ")),
        (".ryo/deps", behind(" fetch ")),
        (".ryo/deps", while_it_writes.to_owned()),
    ] {
        let place = Place::new();
        place.library("icons");
        place.depend_on(&place.by_tag("icons", "v1"));
        fs::create_dir(place.at("elsewhere")).unwrap();
        let text = format!(
            "root='{}'\nlog='{}'\nswap() {{ mv \"$root/{what}\" \"$root/moved\"; \
             ln -s '{}' \"$root/{what}\"; }}\n\
             if [ -e \"$root/moved\" ]; then echo \"$*\" >> \"$log\"; fi\n{text}",
            place.root().display(),
            place.at("log").display(),
            place.at("elsewhere").display(),
        );
        let mut git = alone();
        git.program = script(&place.at("git"), &text);
        let (exit, said) = place.deps_with(&git, &Options::default());
        assert_eq!(exit, Exit::Failed, "{text}: {said}");
        assert!(
            said.contains(&format!("{what}`: it is a link")),
            "{text}: {said}"
        );
        assert!(snapshot(&place.at("elsewhere")).is_empty(), "{text}");
        assert!(!place.at("log").exists(), "git was asked again: {text}");
        assert_eq!(place.lock(), None);
    }
}

/// No message shows what the configuration of the user puts in the place of
/// an address.
#[cfg(unix)]
#[test]
fn what_git_says_hides_the_addresses_of_the_user() {
    let place = Place::new();
    place.depend_on("a = { git = \"https://git.example/team/a.git\", tag = \"v1\" }");
    let with = |change: &dyn Fn(&mut Git)| {
        let mut git = alone();
        change(&mut git);
        let (exit, said) = place.deps_with(&git, &Options::default());
        assert_eq!(exit, Exit::Failed, "{said}");
        assert!(!said.contains("S3CRET"), "{said}");
        assert!(said.contains("`https://git.example/team/a.git`"), "{said}");
        said
    };
    // Nobody listens at such an address, so that nothing is ever sent.
    for instead in [
        "https://me:S3CRET@localhost:1/",
        "https://S3CRET@localhost:1/",
        "https://me:a/S3CRET@localhost:1/",
        "https://me:a@S3CRET@localhost:1/",
        "https://me:S3CRET%0a@localhost:1/",
        "https://localhost:1/S3CRET/",
        "https://localhost:1/me@S3CRET/",
        "https://localhost:1/it's/S3CRET/",
        "https://localhost:1/a?name=my key&token=S3CRET&p=",
        "https://S3CRET/more@localhost:1/",
        "https://localhost:1/a?key=S3CRET&of=",
    ] {
        let configuration = place.at("configuration");
        let text = format!(
            "[url \"{instead}\"]\n\tinsteadOf = https://git.example/\n\
             [http]\n\tproxy =\n"
        );
        write(&configuration, text);
        with(&|git| {
            let global = ("GIT_CONFIG_GLOBAL".into(), configuration.clone().into());
            git.environment.push(global);
        });
    }
    // What was cut off may be a password without its end.
    let text = "printf 'fatal: why\\nfatal: at ' >&2; while :; do printf S3CRET >&2; done\n";
    let said = with(&|git| git.program = script(&place.at("git"), text));
    assert!(said.contains("bytes of errors\n  fatal: why\n"), "{said}");
    // Others can say anything: a server that knows a token, a shell that names
    // the whole command of a helper.
    let text = "cat >&2 <<END\nremote: no https://localhost/S3CRET/a here\n\
                f() { echo password=S3CRET; }; f get: not found\nfatal: no\nEND\nexit 128\n";
    let said = with(&|git| git.program = script(&place.at("git"), text));
    let shown = "\n  remote: no https://localhost/… here\n  fatal: no\n  (lines ";
    assert!(said.contains(shown), "{said}");
}

/// What counts is what is on the disk in the end, and not what git said.
#[cfg(unix)]
#[test]
fn a_file_that_is_not_kept_as_it_is_is_no_copy() {
    let place = Place::new();
    place.library("icons");
    place.depend_on(&place.by_tag("icons", "v1"));
    let mut git = alone();
    // The last answer is given before the file is written. A line that comes
    // between its creation and its contents would be written over.
    let text = "case \"$*\" in *cat-file*) git \"$@\"; file=\"${1#--git-dir=}/../files/main.ryo\"; \
                until [ -s \"$file\" ]; do sleep 0.01; done; echo >> \"$file\";; \
                *) exec git \"$@\";; esac\n";
    git.program = script(&place.at("git"), text);
    let (exit, said) = place.deps_with(&git, &Options::default());
    assert_eq!(exit, Exit::Failed, "{said}");
    assert!(said.contains("does not keep the files"), "{said}");
    assert_eq!(place.lock(), None);
    let copies = fs::read_dir(place.root().join(".ryo/deps")).unwrap();
    assert_eq!(copies.count(), 0);
}

/// Two runs at once in one application: the one that ends last finds what it
/// was about to write.
#[cfg(unix)]
#[test]
fn another_run_can_be_faster() {
    let place = Place::new();
    place.library("icons");
    place.depend_on(&place.by_tag("icons", "v1"));
    place.resolved();
    let lock = place.lock().unwrap();
    let (theirs, ours) = (place.at("theirs"), place.root().join("ryo.lock"));
    let text = format!(
        "case \"$*\" in *ls-tree*) cp '{}' '{}';; esac\nexec git \"$@\"\n",
        theirs.display(),
        ours.display()
    );
    let mut git = alone();
    git.program = script(&place.at("git"), &text);
    let old = [None, Some(format!("{HEAD}# old\n"))];
    for old in &old {
        for (written, expected) in [
            (&lock, Exit::Good),
            // This one has resolved something else, and is not overwritten.
            (&format!("{HEAD}# theirs\n"), Exit::Failed),
        ] {
            fs::remove_dir_all(place.root().join(".ryo")).unwrap();
            fs::remove_file(&ours).unwrap();
            if let Some(old) = old {
                write(&ours, old);
            }
            write(&theirs, written);
            let (exit, said) = place.deps_with(&git, &Options::default());
            assert_eq!(exit, expected, "{said}");
            let is_told = said.contains("another run has written `ryo.lock`");
            assert_eq!(is_told, expected == Exit::Good, "{said}");
            assert_eq!(place.lock().unwrap(), *written);
        }
    }
}

// ---------------------------------------------------------------------------
// Copies.

#[test]
fn a_copy_that_is_not_right_is_refused_and_fetched_again() {
    let place = Place::new();
    place.library("icons");
    place.depend_on(&place.by_tag("icons", "v1"));
    place.resolved();
    let (lock, copy) = (place.lock(), place.copy("icons"));
    let right = snapshot(&copy);
    let spoil: [(&str, &dyn Fn()); 5] = [
        ("changed", &|| {
            fs::write(copy.join("main.ryo"), "pub fn one() -> int { 2 }\n").unwrap()
        }),
        ("cut", &|| fs::remove_file(copy.join("main.ryo")).unwrap()),
        ("more", &|| fs::write(copy.join("a:b"), "").unwrap()),
        ("empty", &|| {
            fs::remove_dir_all(&copy).unwrap();
            fs::create_dir(&copy).unwrap();
        }),
        ("missing", &|| fs::remove_dir_all(&copy).unwrap()),
    ];
    for (what, spoil) in spoil {
        spoil();
        assert_eq!(place.check(), ["R-25.5-2"], "{what}");
        // Without git nothing can be done, and nothing is made worse.
        let (exit, _) = place.deps_with(&no_git(), &Options::default());
        assert_eq!(exit, Exit::Failed, "{what}");
        let said = place.resolved();
        assert!(
            said.contains("fetching") && said.contains("as it was"),
            "{what}: {said}"
        );
        assert_eq!(snapshot(&copy), right, "{what}");
        assert_eq!(place.lock(), lock);
        assert_eq!(place.check(), [""; 0], "{what}");
    }
}

/// The hash of an entry is what counts, also against its own revision.
#[test]
fn a_revision_with_another_hash_is_refused_with_both() {
    let place = Place::new();
    place.library("icons");
    place.depend_on(&place.by_tag("icons", "v1"));
    place.resolved();
    let right = place.locked("icons", "hash");
    let wrong = format!("sha256:{}", "0".repeat(64));
    let lock = place.lock().unwrap().replace(&right, &wrong);
    write(&place.root().join("ryo.lock"), &lock);
    for run in [Place::deps, Place::frozen] {
        let (exit, said) = run(&place);
        assert_eq!(exit, Exit::Refused, "{said}");
        assert!(said.contains(&right) && said.contains(&wrong), "{said}");
        assert_eq!(place.lock().unwrap(), lock);
    }
    let (exit, _) = place.update(&["icons"]);
    assert_eq!(exit, Exit::Good);
    assert_eq!(place.locked("icons", "hash"), right);
}

/// An entry with the name of another package is no entry of this one.
#[test]
fn a_package_with_another_name_than_its_entry_is_refused() {
    let place = Place::new();
    place.library("icons");
    write(&place.at("ui/ryo.toml"), library("ui", ""));
    let icons = place.by_tag("icons", "v1");
    place.depend_on(&(icons + "ui = { path = \"../ui\" }\n"));
    place.resolved();
    let right = place.lock().unwrap();
    let of_icons = right.replace("name = \"icons\"", "name = \"signs\"");
    let of_ui = right.replace("name = \"ui\"", "name = \"view\"");
    for (lock, run) in [
        (&of_icons, &Place::deps as &dyn Fn(&Place) -> _),
        (&of_icons, &Place::frozen),
        (&of_ui, &Place::frozen),
    ] {
        write(&place.root().join("ryo.lock"), lock);
        assert_eq!(place.check(), ["R-25.5-2"]);
        let (exit, said) = run(&place);
        assert_eq!(exit, Exit::Refused, "{said}");
        assert_eq!(said.matches("[DEP0018]").count(), 1, "{said}");
        assert_eq!(place.lock().as_ref(), Some(lock));
    }
    // A directory is what it is by now, and a repository if somebody asks.
    assert_eq!(place.deps().0, Exit::Good);
    assert_eq!(place.lock().as_ref(), Some(&right));
    write(&place.root().join("ryo.lock"), &of_icons);
    assert_eq!(place.update(&["signs"]).0, Exit::Good);
    assert_eq!(place.lock(), Some(right));
}

/// A run that is stopped at the second package keeps the first one, and the
/// old lock.
#[test]
fn a_run_that_is_stopped_leaves_the_old_lock() {
    let place = Place::new();
    place.library("icons");
    place.depend_on(&place.by_tag("icons", "v1"));
    place.resolved();
    let lock = place.lock();
    place.library("another");
    let gone = "gone = { git = \"file:///there/is/no/such/repository\", tag = \"v1\" }\n";
    place.depend_on(&[place.by_tag("another", "v1"), gone.to_owned()].concat());
    let (exit, said) = place.deps();
    assert_eq!(exit, Exit::Failed, "{said}");
    assert_eq!(place.lock(), lock);
    let copies = || {
        fs::read_dir(place.root().join(".ryo/deps"))
            .unwrap()
            .count()
    };
    assert_eq!(copies(), 2, "what was fetched stays");
    // The same if something is refused.
    let refused = "gone = { git = \"http://there.example/x\", tag = \"v1\" }\n";
    place.depend_on(&[place.by_tag("another", "v1"), refused.to_owned()].concat());
    let (exit, said) = place.deps();
    assert_eq!(exit, Exit::Refused, "{said}");
    assert_eq!(place.lock(), lock);
}

// ---------------------------------------------------------------------------
// Directories, and the lock.

#[test]
fn a_directory_is_locked_as_it_is() {
    let place = Place::new();
    write(
        &place.at("ui/ryo.toml"),
        library("ui", "forms = { path = \"../forms\" }"),
    );
    write(&place.at("forms/ryo.toml"), library("forms", ""));
    place.depend_on("anything = { path = \"./x/../../ui\" }\n");
    let said = place.needs_no_git();
    assert!(said.contains("`forms` is new"), "{said}");
    let hash = |path: &str| contents_hash(&DiskLayer::new(place.at(path))).unwrap();
    let expected = format!(
        "{HEAD}\n[[package]]\nname = \"forms\"\npath = \"../forms\"\nhash = \"sha256:{}\"\n\
         \n[[package]]\nname = \"ui\"\npath = \"../ui\"\nhash = \"sha256:{}\"\n",
        hash("forms"),
        hash("ui")
    );
    assert_eq!(place.lock().unwrap(), expected);
    assert_eq!(place.check(), [""; 0]);
    assert!(!place.root().join(".ryo").exists(), "nothing was fetched");

    // A change is refused by the check, and by `--frozen`, and taken here.
    let before = hash("forms").to_string();
    write(&place.at("forms/main.ryo"), "pub fn f() -> int { 1 }\n");
    let after = hash("forms").to_string();
    assert_eq!(place.check(), ["R-25.5-2"]);
    let (exit, said) = place.frozen();
    assert_eq!(exit, Exit::Refused, "{said}");
    assert!(said.contains(&before) && said.contains(&after), "{said}");
    assert_eq!(place.lock().unwrap(), expected);
    let said = place.needs_no_git();
    assert!(said.contains(&before) && said.contains(&after), "{said}");
    assert_eq!(place.check(), [""; 0]);

    // So is another name.
    write(&place.at("ui/ryo.toml"), library("surface", ""));
    let said = place.needs_no_git();
    assert!(said.contains("`surface` was called `ui`"), "{said}");
    assert!(said.contains("`forms` is gone"), "{said}");
    assert_eq!(place.lock().unwrap().matches("[[package]]").count(), 1);
    assert_eq!(place.check(), [""; 0]);
}

#[test]
fn a_lock_without_dependencies_is_not_made_but_kept() {
    let place = Place::new();
    place.needs_no_git();
    assert_eq!(place.lock(), None);
    assert_eq!(place.frozen().0, Exit::Good);
    write(&place.at("ui/ryo.toml"), library("ui", ""));
    place.depend_on("ui = { path = \"../ui\" }\n");
    place.needs_no_git();
    place.depend_on("");
    let lock = place.lock();
    let (exit, said) = place.frozen();
    assert_eq!(exit, Exit::Refused, "{said}");
    assert_eq!(place.lock(), lock);
    place.needs_no_git();
    assert_eq!(place.lock().as_deref(), Some(HEAD));
    assert_eq!(place.frozen().0, Exit::Good);
}

#[test]
fn a_frozen_lock_is_never_written() {
    let place = Place::new();
    place.library("icons");
    write(&place.at("ui/ryo.toml"), library("ui", ""));
    let icons = place.by_tag("icons", "v1");
    let ui = "ui = { path = \"../ui\" }\n";
    // There is none.
    for one in [&icons, ui] {
        place.depend_on(one);
        let (exit, said) = place.frozen();
        assert_eq!(exit, Exit::Refused, "{said}");
        assert!(said.contains("DEP0009"), "{said}");
        assert_eq!(place.lock(), None);
    }
    // It has no entry, or one too many.
    place.depend_on(ui);
    place.resolved();
    let lock = place.lock();
    place.depend_on(&format!("{ui}{icons}"));
    let (exit, said) = place.frozen();
    assert_eq!((exit, place.lock()), (Exit::Refused, lock), "{said}");
    assert!(said.contains("DEP0010"), "{said}");
    place.resolved();
    let lock = place.lock();
    place.depend_on(&icons);
    let (exit, said) = place.frozen();
    assert_eq!(
        (exit, place.lock()),
        (Exit::Refused, lock.clone()),
        "{said}"
    );
    assert!(said.contains("`ui` is gone"), "{said}");
    // It fetches what the lock says.
    place.depend_on(&format!("{ui}{icons}"));
    fs::remove_dir_all(place.root().join(".ryo")).unwrap();
    git(
        &place.at("icons"),
        &["commit", "--quiet", "--allow-empty", "--message=x"],
    );
    git(&place.at("icons"), &["tag", "--force", "v1"]);
    let (exit, said) = place.frozen();
    assert_eq!((exit, place.lock()), (Exit::Good, lock), "{said}");
    assert_eq!(place.check(), [""; 0]);
}

#[test]
fn a_lock_that_cannot_be_used_is_shown_and_left() {
    let place = Place::new();
    write(&place.at("ui/ryo.toml"), library("ui", ""));
    place.depend_on("ui = { path = \"../ui\" }\n");
    for lock in [
        "",
        "version = 2\n",
        "<<<<<<< ours\n",
        "version = 1\nnew = 1\n",
    ] {
        write(&place.root().join("ryo.lock"), lock);
        for run in [Place::deps, Place::frozen, |place: &Place| {
            place.update(&["ui"])
        }] {
            let (exit, said) = run(&place);
            assert_eq!(exit, Exit::Refused, "{lock}: {said}");
            assert!(
                said.contains("DEP0008") && said.contains("delete it"),
                "{said}"
            );
            assert_eq!(place.lock().as_deref(), Some(lock));
        }
    }
    // Line ends of another system are read, and written anew.
    fs::remove_file(place.root().join("ryo.lock")).unwrap();
    place.resolved();
    let lock = place.lock().unwrap();
    write(&place.root().join("ryo.lock"), lock.replace('\n', "\r\n"));
    assert_eq!(place.check(), [""; 0]);
    place.resolved();
    assert_eq!(place.lock().unwrap(), lock);
}

#[test]
fn a_description_that_leaves_packages_unknown_is_shown() {
    let place = Place::new();
    write(&place.at("ui/ryo.toml"), library("ui", ""));
    let ui = "ui = { path = \"../ui\" }\n";
    let good = || {
        place.depend_on(ui);
        fs::read_to_string(place.root().join("ryo.toml")).unwrap()
    };
    let toml = place.root().join("ryo.toml");
    // Of the application.
    for text in [
        good().replace(ui, &format!("{ui}other = {{ }}\n")),
        good().replace("name = \"harbour\"\n", ""),
        good().replace("[package]", "[package"),
    ] {
        write(&toml, text);
        let (exit, said) = place.deps();
        assert_eq!(exit, Exit::Refused, "{said}");
        assert!(said.contains("CFG"), "{said}");
        assert_eq!(place.lock(), None);
    }
    fs::remove_file(&toml).unwrap();
    let (exit, said) = place.deps();
    assert_eq!(exit, Exit::Refused, "{said}");
    assert!(said.contains("CFG0009"), "{said}");
    // Of a package.
    good();
    for text in [
        library("ui", "x = { }"),
        library("ui", "").replace("name = \"ui\"\n", ""),
    ] {
        write(&place.at("ui/ryo.toml"), text);
        let (exit, said) = place.deps();
        assert_eq!(exit, Exit::Refused, "{said}");
        assert!(said.contains("CFG"), "{said}");
        assert_eq!(place.lock(), None);
    }
    // Other mistakes do no harm.
    write(
        &place.at("ui/ryo.toml"),
        library("ui", "") + "\n[server]\nnothing = 1\n",
    );
    write(&toml, good().replace("edition = \"1\"", "edition = \"9\""));
    let said = place.resolved();
    assert!(!said.contains("CFG"), "{said}");
}

/// The walk finds two sources of one package, which no lock can hold.
#[test]
fn two_sources_of_one_package_are_refused() {
    let place = Place::new();
    place.library("icons");
    git(&place.at("icons"), &["tag", "v2"]);
    write(
        &place.at("ui/ryo.toml"),
        library("ui", &place.by_tag("icons", "v2")),
    );
    place.depend_on(&format!(
        "{}ui = {{ path = \"../ui\" }}\n",
        place.by_tag("icons", "v1")
    ));
    let (exit, said) = place.deps();
    assert_eq!(exit, Exit::Refused, "{said}");
    assert!(said.contains("DEP0020"), "{said}");
    // The first place is that in the application, for it is nearer.
    let first = said.find("../ui/ryo.toml").expect(&said);
    assert!(said[first..].contains("this is `icons` already"), "{said}");
    assert_eq!(place.lock(), None);
}

/// Of two sources of one name, the one that is nearer to the application has
/// it, whichever way comes first by name.
#[test]
fn the_nearer_source_has_the_name() {
    let far = |name: &str| format!("{name} = {{ path = \"../{name}\" }}\n");
    for (near, way) in [("a", "b"), ("b", "a")] {
        let place = Place::new();
        for (at, name) in [("one", "icons"), ("two", "icons")] {
            write(&place.at(&format!("{at}/ryo.toml")), library(name, ""));
        }
        for (package, dependencies) in [(near, far("one")), (way, far("c")), ("c", far("two"))] {
            let toml = library(package, &dependencies);
            write(&place.at(&format!("{package}/ryo.toml")), toml);
        }
        place.depend_on(&[far("a"), far("b")].concat());
        let (exit, said) = place.deps();
        assert_eq!(exit, Exit::Refused, "{said}");
        assert_eq!(said.matches("[DEP0020]").count(), 1, "{said}");
        let refused = said.find("../c/ryo.toml:7:1").expect(&said);
        let related = said.find(&format!("../{near}/ryo.toml:7:1")).expect(&said);
        assert!(refused < related, "{said}");
    }
}

#[test]
fn a_circle_is_refused_here_too() {
    let place = Place::new();
    write(
        &place.at("a/ryo.toml"),
        library("a", "b = { path = \"../b\" }"),
    );
    write(
        &place.at("b/ryo.toml"),
        library("b", "a = { path = \"../a\" }"),
    );
    place.depend_on("a = { path = \"../a\" }\n");
    let (exit, said) = place.deps();
    assert_eq!(exit, Exit::Refused, "{said}");
    assert!(said.contains("DEP0021"), "{said}");
    assert_eq!(place.lock(), None);
}

/// As text the path names a directory beside the application. It is the
/// application.
#[test]
fn a_directory_that_holds_the_application_is_found_out() {
    let place = Place::new();
    let mut paths = vec!["../harbour"];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(place.root(), place.at("same")).unwrap();
        std::os::unix::fs::symlink(place.directory.path(), place.at("around")).unwrap();
        paths.extend(["../same", "../around"]);
    }
    for path in paths {
        place.depend_on(&format!("a = {{ path = \"{path}\" }}\n"));
        let (exit, said) = place.deps();
        assert_eq!(exit, Exit::Refused, "{said}");
        assert!(said.contains("DEP0005"), "{path}: {said}");
        assert_eq!(place.lock(), None);
    }
}

#[test]
fn only_a_package_of_the_lock_is_updated() {
    let place = Place::new();
    place.library("icons");
    place.depend_on(&place.by_tag("icons", "v1"));
    let asked = |names: &[&str], frozen: bool| {
        let update = names.iter().map(|name| (*name).to_owned()).collect();
        // Nothing is fetched for a wrong call.
        place.deps_with(&no_git(), &Options { update, frozen })
    };
    let (exit, said) = asked(&["icons"], false);
    assert_eq!(exit, Exit::Failed, "there is no lock yet: {said}");
    place.resolved();
    let lock = place.lock();
    for (names, frozen) in [
        (&["ui"][..], false),
        (&["icons", "ui"], false),
        (&["icons"], true),
        (&["ui"], true),
    ] {
        let (exit, said) = asked(names, frozen);
        assert_eq!(exit, Exit::Failed, "{said}");
        assert!(
            said.contains(if frozen { "--frozen" } else { "`ui`" }),
            "{said}"
        );
        assert_eq!(place.lock(), lock);
    }
}

/// A package from outside that names another one from outside. The program in
/// place of git leads the addresses to this machine.
#[cfg(unix)]
#[test]
fn a_fetched_package_can_name_another_one() {
    let place = Place::new();
    place.library("icons");
    let far =
        |name: &str| format!("{name} = {{ git = \"https://git.example/{name}\", tag = \"v1\" }}\n");
    let toml = library("ui", &far("icons"));
    place.commit(
        "ui",
        &[
            ("ryo.toml", &toml),
            ("main.ryo", "pub fn f() -> int { icons.one() }\n"),
        ],
    );
    git(&place.at("ui"), &["tag", "v1"]);
    let text = format!(
        "for one do\n  shift\n  case \"$one\" in https://git.example/*) \
         one=\"file://{}/${{one#https://git.example/}}\";; esac\n  set -- \"$@\" \"$one\"\ndone\n\
         export GIT_ALLOW_PROTOCOL=file\nexec git \"$@\"\n",
        place.directory.path().display()
    );
    let mut git = alone();
    git.program = script(&place.at("git"), &text);
    place.depend_on(&far("ui"));
    write(&place.root().join("main.ryo"), "fn g() -> int { ui.f() }\n");
    let (exit, said) = place.deps_with(&git, &Options::default());
    assert_eq!(exit, Exit::Good, "{said}");
    assert_eq!(place.lock().unwrap().matches("[[package]]").count(), 2);
    assert_eq!(place.check(), [""; 0]);
    let (exit, _) = place.deps_with(&no_git(), &Options::default());
    assert_eq!(exit, Exit::Good);
}
