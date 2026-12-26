//! What the check says of dependencies (§25.5): each reason to refuse one, and
//! what holds for those that are there.

use ryo_driver::check::{
    CheckError, Checked, DiskLayer, FileLayer, MemoryLayer, Stage, check, check_at,
};
use ryo_driver::deps::{MAX_BYTES, MAX_FILES, MAX_PACKAGES, MAX_PATH, MAX_TAG, contents_hash};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

const REVISION: &str = "0123456789abcdef0123456789abcdef01234567";
const OTHER_REVISION: &str = "76543210fedcba9876543210fedcba9876543210";
const NO_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Files, each with its path.
type Files = Vec<(String, String)>;

/// The application's `ryo.toml` with these lines as its dependencies.
fn application(dependencies: &str) -> String {
    format!(
        "[package]\nname = \"harbour\"\nedition = \"1\"\n\n\
         [app]\norigin = \"env:ORIGIN\"\nsecret = \"env:SECRET\"\n\n\
         [dependencies]\n{dependencies}\n"
    )
}

/// `ryo.toml` of a library with these lines as its dependencies.
fn library(name: &str, dependencies: &str) -> String {
    format!(
        "[package]\nname = \"{name}\"\nedition = \"1\"\nkind = \"lib\"\n\n\
         [dependencies]\n{dependencies}\n"
    )
}

fn files(all: &[(&str, &str)]) -> Files {
    let owned = |(path, text): &(&str, &str)| ((*path).to_owned(), (*text).to_owned());
    all.iter().map(owned).collect()
}

fn hash(files: &Files) -> String {
    let layer: MemoryLayer = files.iter().cloned().collect();
    contents_hash(&layer)
        .expect("the contents are taken")
        .to_string()
}

/// An application with its packages and its lock.
#[derive(Clone, Default)]
struct World {
    files: MemoryLayer,
    entries: Vec<String>,
}

impl World {
    /// An application with these dependencies.
    fn of(dependencies: &str) -> World {
        let mut world = World::default();
        world.files.insert("ryo.toml", application(dependencies));
        world
    }

    fn file(mut self, path: &str, text: &str) -> World {
        self.files.insert(path, text);
        self
    }

    /// Puts a package in a directory of the application, with its entry.
    fn directory(self, name: &str, path: &str, files: &Files) -> World {
        let hash = hash(files);
        let entry = by_path(name, path, &hash);
        self.lay(path, files).entry(entry)
    }

    /// Stores a copy of a package that is fetched, with its entry.
    fn stored(self, name: &str, pin: &str, files: &Files) -> World {
        let hash = hash(files);
        let entry = by_git(name, pin, REVISION, &hash);
        self.lay(&format!(".ryo/deps/{hash}"), files).entry(entry)
    }

    fn lay(mut self, directory: &str, files: &Files) -> World {
        for (path, text) in files {
            self.files
                .insert(format!("{directory}/{path}"), text.clone());
        }
        self
    }

    fn entry(mut self, entry: String) -> World {
        self.entries.push(entry);
        self
    }

    fn layer(&self) -> MemoryLayer {
        let mut files = self.files.clone();
        if !self.entries.is_empty() {
            files.insert(
                "ryo.lock",
                format!("version = 1\n{}", self.entries.concat()),
            );
        }
        files
    }

    fn check(&self) -> Checked {
        check(&self.layer()).expect("memory can be read")
    }

    /// What is reported: the rule, the file and the text that is marked.
    fn reports(&self) -> Vec<(String, String, String)> {
        reports(&self.check())
    }

    /// That this is the one report, and what its message is.
    #[track_caller]
    fn refused(&self, rule: &str, file: &str, marked: &str) -> String {
        let checked = self.check();
        let expected = [(rule.to_owned(), file.to_owned(), marked.to_owned())];
        assert_eq!(reports(&checked), expected, "{:#?}", checked.diagnostics);
        assert!(
            !checked.diagnostics[0].hints().is_empty(),
            "it says what to do"
        );
        checked.diagnostics[0].message().to_owned()
    }

    #[track_caller]
    fn is_good(&self) -> Checked {
        let checked = self.check();
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        assert_eq!(checked.unread_dependencies().count(), 0);
        checked
    }
}

fn reports(checked: &Checked) -> Vec<(String, String, String)> {
    let all = checked.diagnostics.iter().map(|one| {
        let span = one.span();
        let file = checked.sources.file(span.file);
        let marked = &file.text()[span.start() as usize..span.end() as usize];
        (
            one.rule().to_owned(),
            file.name().to_owned(),
            marked.to_owned(),
        )
    });
    all.collect()
}

fn by_path(name: &str, path: &str, hash: &str) -> String {
    format!("[[package]]\nname = \"{name}\"\npath = \"{path}\"\nhash = \"sha256:{hash}\"\n")
}

/// `pin` is the address and what follows it, as `ryo.toml` has them.
fn by_git(name: &str, pin: &str, revision: &str, hash: &str) -> String {
    let lines = pin.replace(", ", "\n");
    format!(
        "[[package]]\nname = \"{name}\"\n{lines}\nrevision = \"{revision}\"\n\
         hash = \"sha256:{hash}\"\n"
    )
}

const ICONS: &str = "git = \"https://git.example/icons.git\", tag = \"v1.2.0\"";

/// A library `ui` with one function.
fn ui() -> Files {
    let main = "pub fn title() -> str { \"Harbour\" }\n";
    files(&[("ryo.toml", &library("ui", "")), ("main.ryo", main)])
}

fn icons() -> Files {
    let main = "pub fn anchor() -> str { \"anchor\" }\n";
    files(&[("ryo.toml", &library("icons", "")), ("main.ryo", main)])
}

fn names(checked: &Checked) -> Vec<String> {
    let types = &checked.program.types;
    let all = checked.program.packages().iter();
    all.map(|(_, one)| types.text(one.name).to_owned())
        .collect()
}

// ---------------------------------------------------------------------------
// What is there.

#[test]
fn what_a_dependency_shows_can_be_used() {
    let world = World::of(&format!(
        "ui = {{ path = \"vendor/ui\" }}\nicons = {{ {ICONS} }}"
    ))
    .directory("ui", "vendor/ui", &ui())
    .stored("icons", ICONS, &icons())
    .file(
        "main.ryo",
        "fn f() -> str { ui.title() }\nfn g() -> str { icons.anchor() }\n",
    );
    let checked = world.is_good();
    assert!(checked.ran(Stage::Names));
    assert_eq!(names(&checked), ["harbour", "icons", "ui"]);
    // §25.5(3): only what its root module shows.
    let hidden = world
        .clone()
        .file("main.ryo", "fn f() -> str { ui.nothing() }\n");
    assert_eq!(hidden.reports().len(), 1, "{:?}", hidden.reports());
}

/// The key is a name for the uses, and may be another one than the package's.
#[test]
fn the_key_is_the_name_in_the_source() {
    let world = World::of("forms = { path = \"vendor/ui\" }")
        .directory("ui", "vendor/ui", &ui())
        .file("main.ryo", "fn f() -> str { forms.title() }\n");
    assert_eq!(names(&world.is_good()), ["harbour", "ui"]);
    let by_its_own = world.file("main.ryo", "fn f() -> str { ui.title() }\n");
    assert_eq!(by_its_own.reports().len(), 1);
}

#[test]
fn packages_stand_in_the_order_of_their_names() {
    let leaf = |name: &str| files(&[("ryo.toml", &library(name, ""))]);
    let world = World::of("z = { path = \"v/1\" }\ny = { path = \"v/2\" }\nx = { path = \"v/3\" }")
        .directory("alpha", "v/1", &leaf("alpha"))
        .directory("beta", "v/3", &leaf("beta"))
        .directory("gamma", "v/2", &leaf("gamma"));
    let checked = world.is_good();
    assert_eq!(names(&checked), ["harbour", "alpha", "beta", "gamma"]);
    let own: Vec<&str> = checked
        .dependencies
        .iter()
        .map(|one| &*one.package.name)
        .collect();
    assert_eq!(own, ["alpha", "beta", "gamma"]);
}

/// §25.6(1). There is one edition so far, so another one is a mistake; but it
/// is that of its package alone.
#[test]
fn each_package_keeps_its_edition() {
    let without = library("ui", "").replace("edition = \"1\"\n", "");
    let ui = files(&[
        ("ryo.toml", &without),
        ("main.ryo", "pub fn a() -> int { 1 }\n"),
    ]);
    let world = World::of(&format!(
        "ui = {{ path = \"vendor/ui\" }}\nicons = {{ {ICONS} }}"
    ))
    .directory("ui", "vendor/ui", &ui)
    .stored("icons", ICONS, &icons())
    .file("main.ryo", "fn f() -> int { ui.a() }\n");
    let checked = world.check();
    let types = &checked.program.types;
    let all = checked.program.packages().iter();
    let editions: Vec<(&str, &str)> = all
        .map(|(_, one)| (types.text(one.name), &*one.edition))
        .collect();
    assert_eq!(editions, [("harbour", "1"), ("icons", "1"), ("ui", "")]);
    // The reader's report is there as for the application, and the package too.
    let reports = reports(&checked);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].1, "./vendor/ui/ryo.toml");
}

#[test]
fn a_package_that_two_others_name_is_one() {
    let shared = files(&[
        ("ryo.toml", &library("shared", "")),
        ("main.ryo", "pub fn one() -> int { 1 }\n"),
    ]);
    let user = |name: &str, path: &str| {
        let toml = library(name, &format!("s = {{ path = \"{path}\" }}"));
        files(&[
            ("ryo.toml", &toml),
            ("main.ryo", "pub fn f() -> int { s.one() }\n"),
        ])
    };
    let world = World::of("a = { path = \"v/a\" }\nb = { path = \"b\" }")
        .directory("a", "v/a", &user("a", "../shared"))
        .directory("b", "b", &user("b", "../v/./x/../shared"))
        .directory("shared", "v/shared", &shared)
        .lay("v/x", &Files::new());
    // The application has the files of `a` and `b` as modules too, and does
    // not know their `s`.
    let checked = world.check();
    assert!(
        checked
            .diagnostics
            .iter()
            .all(|one| one.rule() == "R-4.4-2")
    );
    assert_eq!(names(&checked), ["harbour", "a", "b", "shared"]);
    let places: Vec<Option<usize>> = checked
        .dependencies
        .iter()
        .flat_map(|one| &one.package.dependencies)
        .map(|one| one.package)
        .collect();
    assert_eq!(places, [Some(3), Some(3)]);
}

/// A directory inside of the application is both: modules of the application
/// and a package.
#[test]
fn a_package_inside_holds_modules_of_the_application_too() {
    let world = World::of("ui = { path = \"vendor/ui\" }")
        .directory("ui", "vendor/ui", &ui())
        .file(
            "main.ryo",
            "fn f() -> str { ui.title() + vendor.ui.title() }\n",
        );
    let checked = world.is_good();
    let names: Vec<&str> = checked.sources.iter().map(|one| one.name()).collect();
    for name in [
        "vendor/ui/main.ryo",
        "./vendor/ui/main.ryo",
        "./vendor/ui/ryo.toml",
    ] {
        assert!(names.contains(&name), "{name}: {names:?}");
    }
}

/// A `ryo.lock` in a dependency says nothing, but it is one of its files.
#[test]
fn the_lock_of_a_dependency_is_a_file_like_any_other() {
    let mut with_lock = ui();
    with_lock.push(("ryo.lock".to_owned(), "version = 7\n".to_owned()));
    World::of("ui = { path = \"vendor/ui\" }")
        .directory("ui", "vendor/ui", &with_lock)
        .is_good();
    let changed = World::of("ui = { path = \"vendor/ui\" }")
        .directory("ui", "vendor/ui", &with_lock)
        .file("vendor/ui/ryo.lock", "version = 8\n");
    changed.refused("R-25.5-2", "ryo.toml", "ui");
}

// ---------------------------------------------------------------------------
// The rows, from the first.

/// What a dependency is written as, what is marked, and the rule.
#[test]
fn a_form_that_is_not_taken_is_refused_where_it_is_written() {
    let long = format!("v{}", "1".repeat(MAX_TAG));
    let long_tag = format!("git = \"https://git.example/a.git\", tag = \"{long}\"");
    let long_marked = format!("\"{long}\"");
    for (source, marked, rule) in [
        (
            "git = \"http://git.example/a\", tag = \"v1\"",
            "\"http://git.example/a\"",
            "R-25.5-1",
        ),
        (
            "git = \"ext::sh -c x\", rev = \"3f9a0c1\"",
            "\"ext::sh -c x\"",
            "R-25.5-1",
        ),
        (
            "git = \"../icons\", tag = \"v1\"",
            "\"../icons\"",
            "R-25.5-1",
        ),
        (
            "git = \"https://a:b@git.example/a\", tag = \"v1\"",
            "\"https://a:b@git.example/a\"",
            "R-25.5-1",
        ),
        (
            "git = \"https://git.example/a.git\", tag = \"v1..2\"",
            "\"v1..2\"",
            "R-25.5-1",
        ),
        (
            "git = \"https://git.example/a.git\", tag = \"-v1\"",
            "\"-v1\"",
            "R-25.5-1",
        ),
        (&long_tag, &long_marked, "R-1.4-P1"),
        ("path = \"/vendor/ui\"", "\"/vendor/ui\"", "R-25.5-1"),
        ("path = \"vendor//ui\"", "\"vendor//ui\"", "R-25.5-1"),
        ("path = \"vendor/ui/\"", "\"vendor/ui/\"", "R-25.5-1"),
        ("path = 'vendor\\ui'", "'vendor\\ui'", "R-25.5-1"),
        ("path = \"C:ui\"", "\"C:ui\"", "R-25.5-1"),
        ("path = \".\"", "\".\"", "R-25.5-1"),
        ("path = \"vendor/..\"", "\"vendor/..\"", "R-25.5-1"),
        ("path = \"..\"", "\"..\"", "R-25.5-1"),
        ("path = \"../..\"", "\"../..\"", "R-25.5-1"),
    ] {
        let world = World::of(&format!("ui = {{ {source} }}"))
            .file("main.ryo", "fn f() -> int { ui.x() }\n");
        // With and without a lock: this comes first.
        let message = world.refused(rule, "ryo.toml", marked);
        assert!(
            !message.contains("a:b@"),
            "a password is not shown: {message}"
        );
        world
            .entry(by_path("other", "other", NO_HASH))
            .refused(rule, "ryo.toml", marked);
    }
}

#[test]
fn a_fetched_package_names_no_place_on_this_machine() {
    for (source, marked) in [
        ("path = \"../ui\"", "\"../ui\""),
        ("path = \"inner\"", "\"inner\""),
        // Not even judged by its form.
        ("path = \"/\"", "\"/\""),
        (
            "git = \"file:///srv/ui.git\", tag = \"v1\"",
            "\"file:///srv/ui.git\"",
        ),
    ] {
        let toml = library("icons", &format!("ui = {{ {source} }}"));
        let icons = files(&[("ryo.toml", &toml), ("inner/ryo.toml", &library("ui", ""))]);
        let world = World::of(&format!("icons = {{ {ICONS} }}")).stored("icons", ICONS, &icons);
        let file = format!(".ryo/deps/{}/ryo.toml", hash(&icons));
        world.refused("R-25.5-1", &file, marked);
    }
    // The application may, and so may a package that it has by a path.
    let by_file = "git = \"file:///srv/icons.git\", tag = \"v1\"";
    World::of(&format!("icons = {{ {by_file} }}"))
        .stored("icons", by_file, &icons())
        .is_good();
}

/// The three cases that are finished, and with them the rest of what has no
/// lock.
#[test]
fn without_a_lock_every_dependency_is_refused() {
    for source in [
        ICONS,
        "git = \"https://git.example/icons.git\", rev = \"3f9a0c1\"",
        "path = \"vendor/ui\"",
        "path = \"../ui\"",
        &format!("git = \"https://git.example/icons.git\", rev = \"{REVISION}\""),
    ] {
        let mut world = World::of(&format!("one = {{ {source} }}"))
            .lay("vendor/ui", &ui())
            .file("main.ryo", "fn f() -> str { one.title() }\n");
        world.refused("R-25.5-2", "ryo.toml", "one");
        // Nor is there anything to hold it against if it is about another one.
        world = world.entry(by_path("other", "other", NO_HASH));
        world.refused("R-25.5-2", "ryo.toml", "one");
    }
}

#[test]
fn an_entry_is_of_exactly_one_source() {
    let (hash, files) = (hash(&icons()), icons());
    let world =
        |source: &str| World::of(&format!("icons = {{ {source} }}")).stored("icons", ICONS, &files);
    world(ICONS).is_good();
    for other in [
        ICONS.replace("v1.2.0", "v1.2.1"),
        ICONS.replace("icons.git", "icons"),
        ICONS.replace("tag = \"v1.2.0\"", &format!("rev = \"{REVISION}\"")),
        format!("path = \".ryo/deps/{hash}\""),
    ] {
        let message = world(&other).refused("R-25.5-2", "ryo.toml", "icons");
        assert!(message.contains("no entry"), "{message}");
    }
}

#[test]
fn a_rev_is_the_revision_of_its_entry() {
    let rev = |revision: &str| format!("git = \"https://git.example/i.git\", rev = \"{revision}\"");
    let world = |of_the_entry: &str| {
        let hash = hash(&icons());
        World::of(&format!("icons = {{ {} }}", rev(REVISION)))
            .lay(&format!(".ryo/deps/{hash}"), &icons())
            .entry(by_git("icons", &rev(REVISION), of_the_entry, &hash))
    };
    world(REVISION).is_good();
    let message = world(OTHER_REVISION).refused("R-25.5-2", "ryo.toml", "icons");
    assert!(message.contains(OTHER_REVISION), "{message}");
    // What is no whole id has a reason of its own.
    for short in [
        "3f9a0c1",
        "main",
        &REVISION.to_uppercase(),
        &format!("{REVISION}0"),
    ] {
        let world =
            World::of(&format!("icons = {{ {} }}", rev(short))).stored("other", ICONS, &icons());
        let message = world.refused("R-25.5-2", "ryo.toml", "icons");
        assert!(message.contains("not the whole id"), "{message}");
    }
}

#[test]
fn what_is_not_there_is_refused() {
    let hash = hash(&icons());
    let world =
        World::of(&format!("icons = {{ {ICONS} }}")).entry(by_git("icons", ICONS, REVISION, &hash));
    let message = world.refused("R-25.5-2", "ryo.toml", "icons");
    assert!(message.contains("has not been fetched"), "{message}");
    // Another copy is none of this one.
    world
        .lay(&format!(".ryo/deps/{NO_HASH}"), &icons())
        .refused("R-25.5-2", "ryo.toml", "icons");

    for path in ["vendor/ui", "vendor", "main.ryo", "../ui"] {
        let world = World::of(&format!("ui = {{ path = \"{path}\" }}"))
            .file("main.ryo", "")
            .file("vendors/ui/ryo.toml", "")
            .entry(by_path("ui", path, NO_HASH));
        world.refused("R-25.5-2", "ryo.toml", "ui");
    }
}

#[test]
fn a_path_that_not_every_system_holds_is_refused() {
    let here = "ui = { path = \"vendor/ui\" }";
    for path in [
        "vendor/ui/a:b",
        "vendor/ui/MAIN.ryo",
        "vendor/ui/x.",
        "vendor/ui/.GIT/x",
    ] {
        let world = World::of(here)
            .directory("ui", "vendor/ui", &ui())
            .file(path, "");
        let message = world.refused("R-25.5-2", "ryo.toml", "ui");
        let path = path.strip_prefix("vendor/ui/").unwrap();
        assert!(
            message.to_lowercase().contains(&path.to_lowercase()),
            "{message}"
        );
    }
    // Neither does every system hold two directories that differ only in case,
    // though no two files of them do.
    let two = |path: &str| {
        World::of(here)
            .directory("ui", "vendor/ui", &ui())
            .file("vendor/ui/Forms/x", "")
            .file(path, "")
    };
    let message = two("vendor/ui/forms/y").refused("R-25.5-2", "ryo.toml", "ui");
    assert!(
        message.contains("`forms/y`") && message.contains("`Forms`"),
        "{message}"
    );
    // What does not count is not judged.
    World::of(here)
        .directory("ui", "vendor/ui", &ui())
        .file("vendor/ui/.git/a:b", "")
        .file("vendor/ui/.ryo/x.", "")
        .file("vendor/ui/a/.DS_Store", "")
        .is_good();
}

#[test]
fn contents_beyond_a_limit_are_refused() {
    let here = "ui = { path = \"vendor/ui\" }";
    let world = World::of(here).directory("ui", "vendor/ui", &ui());
    let mut many = world.clone();
    for nth in 0..MAX_FILES {
        many = many.file(&format!("vendor/ui/{nth}"), "");
    }
    let message = many.refused("R-1.4-P1", "ryo.toml", "ui");
    assert!(message.contains("10002 files"), "{message}");
    let long = "a".repeat(MAX_PATH + 1);
    let message = world
        .clone()
        .file(&format!("vendor/ui/{long}"), "")
        .refused("R-1.4-P1", "ryo.toml", "ui");
    assert!(message.contains("1025 bytes"), "{message}");
    let large = "a".repeat(usize::try_from(MAX_BYTES).unwrap());
    world
        .file("vendor/ui/large", &large)
        .refused("R-1.4-P1", "ryo.toml", "ui");
}

#[test]
fn an_application_has_a_limited_number_of_packages() {
    let world = |count: usize| {
        let mut dependencies = String::new();
        let mut world = World::default();
        for nth in 1..=count {
            let name = format!("p{nth:03}");
            dependencies += &format!("{name} = {{ path = \"v/{name}\" }}\n");
            let toml = library(&name, "");
            world = world.directory(&name, &format!("v/{name}"), &files(&[("ryo.toml", &toml)]));
        }
        world.file("ryo.toml", &application(&dependencies))
    };
    let checked = world(MAX_PACKAGES - 1).is_good();
    assert_eq!(names(&checked).len(), MAX_PACKAGES);
    world(MAX_PACKAGES).refused("R-1.4-P1", "ryo.toml", &format!("p{MAX_PACKAGES}"));
}

/// The condition that all of this is for.
#[test]
fn other_contents_stop_the_check_with_both_hashes() {
    let changes: [(&str, Option<&str>); 5] = [
        ("main.ryo", Some("pub fn title() -> str { \"Harbor\" }\n")),
        (
            "main.ryo",
            Some("pub fn title() -> str { \"Harbour\" }\r\n"),
        ),
        ("main.ryo", None),
        ("new.ryo", Some("")),
        ("assets/anchor.svg", Some("<svg/>")),
    ];
    for (path, bytes) in changes {
        let mut changed: BTreeMap<String, String> = ui().into_iter().collect();
        match bytes {
            Some(bytes) => drop(changed.insert(path.to_owned(), bytes.to_owned())),
            None => drop(changed.remove(path)),
        }
        let changed: Files = changed.into_iter().collect();
        let (locked, found) = (hash(&ui()), hash(&changed));
        assert_ne!(locked, found);
        let by_path = World::of("ui = { path = \"vendor/ui\" }")
            .lay("vendor/ui", &changed)
            .entry(by_path("ui", "vendor/ui", &locked));
        let fetched = World::of(&format!("ui = {{ {ICONS} }}"))
            .lay(&format!(".ryo/deps/{locked}"), &changed)
            .entry(by_git("ui", ICONS, REVISION, &locked));
        for world in [by_path, fetched] {
            let message = world.refused("R-25.5-2", "ryo.toml", "ui");
            for hash in [&locked, &found] {
                assert!(message.contains(&format!("sha256:{hash}")), "{message}");
            }
            // It stops there: nothing of it is in the program.
            let checked = world
                .file("main.ryo", "fn f() -> str { ui.nothing() }\n")
                .check();
            assert_eq!(checked.diagnostics.len(), 1);
            assert_eq!(names(&checked), ["harbour"]);
            assert!(checked.dependencies.is_empty());
        }
    }
}

#[test]
fn a_directory_without_a_description_is_no_package() {
    let bare = files(&[
        ("main.ryo", "pub fn title() -> str { \"\" }\n"),
        ("a/ryo.toml", ""),
    ]);
    let world = World::of("ui = { path = \"vendor/ui\" }").directory("ui", "vendor/ui", &bare);
    world.refused("R-4.1-1", "ryo.toml", "ui");
    World::of(&format!("ui = {{ {ICONS} }}"))
        .stored("ui", ICONS, &bare)
        .refused("R-4.1-1", "ryo.toml", "ui");
}

#[test]
fn a_package_has_the_name_of_its_entry() {
    let world = World::of("ui = { path = \"vendor/ui\" }").directory("forms", "vendor/ui", &ui());
    let message = world.refused("R-25.5-2", "ryo.toml", "ui");
    assert!(
        message.contains("`ui`") && message.contains("`forms`"),
        "{message}"
    );
}

#[test]
fn an_application_is_no_dependency() {
    let toml = application("").replace("harbour", "ui");
    for toml in [toml.clone(), toml.replace("[app]", "kind = \"app\"\n[app]")] {
        let other = files(&[("ryo.toml", &toml)]);
        let world = World::of("ui = { path = \"vendor/ui\" }").directory("ui", "vendor/ui", &other);
        world.refused("R-25.2-T1-2", "ryo.toml", "ui");
    }
}

#[test]
fn one_package_has_the_name_of_the_application() {
    let other = files(&[("ryo.toml", &library("harbour", ""))]);
    let world =
        World::of("ui = { path = \"vendor/ui\" }").directory("harbour", "vendor/ui", &other);
    world.refused("R-25.2-T1-1", "ryo.toml", "ui");
    let checked = world.check();
    let [related] = checked.diagnostics[0].related() else {
        panic!("{:?}", checked.diagnostics);
    };
    let text = checked.sources.file(related.span.file).text();
    let marked = &text[related.span.start() as usize..related.span.end() as usize];
    assert_eq!(marked, "name = \"harbour\"");
}

/// Two sources of one package have two entries of one name, which no lock has.
/// So the second one has none.
#[test]
fn a_second_source_of_a_package_has_no_entry() {
    let other = "git = \"https://git.example/icons.git\", tag = \"v2\"";
    let toml = library("ui", &format!("icons = {{ {other} }}"));
    let ui = files(&[("ryo.toml", &toml)]);
    let world = World::of(&format!(
        "icons = {{ {ICONS} }}\nui = {{ path = \"vendor/ui\" }}"
    ))
    .stored("icons", ICONS, &icons())
    .directory("ui", "vendor/ui", &ui);
    world.refused("R-25.5-2", "./vendor/ui/ryo.toml", "icons");
}

#[test]
fn a_circle_is_refused_where_it_is_closed() {
    let toml = |name: &str, to: &[&str]| {
        let to = to
            .iter()
            .map(|to| format!("{to} = {{ path = \"../{to}\" }}\n"));
        files(&[("ryo.toml", &library(name, &to.collect::<String>()))])
    };
    let world = World::of("a = { path = \"v/a\" }").directory("a", "v/a", &toml("a", &["a"]));
    let message = world.refused("R-25.5-1", "./v/a/ryo.toml", "a");
    assert!(message.contains("`a` depends on itself"), "{message}");

    // The walk goes a, b, c and back; `c` closes it whatever else leads there.
    let world = World::of("c = { path = \"v/c\" }\na = { path = \"v/a\" }")
        .directory("a", "v/a", &toml("a", &["b"]))
        .directory("b", "v/b", &toml("b", &["c", "d"]))
        .directory("c", "v/c", &toml("c", &["a", "d"]))
        .directory("d", "v/d", &toml("d", &[]));
    let message = world.refused("R-25.5-1", "./v/c/ryo.toml", "a");
    assert!(message.contains("`a`, `b`, `c`, `a`"), "{message}");
    let checked = world.check();
    assert_eq!(
        names(&checked),
        ["harbour", "a", "b", "c", "d"],
        "all are loaded"
    );
    let places: Vec<Option<usize>> = checked
        .dependencies
        .iter()
        .flat_map(|one| &one.package.dependencies)
        .map(|one| one.package)
        .collect();
    assert_eq!(places, [Some(2), Some(3), Some(4), None, Some(4)]);

    // What only leads to a circle is no part of it.
    let world = World::of("a = { path = \"v/a\" }")
        .directory("a", "v/a", &toml("a", &["b"]))
        .directory("b", "v/b", &toml("b", &["c"]))
        .directory("c", "v/c", &toml("c", &["d"]))
        .directory("d", "v/d", &toml("d", &["c"]));
    let message = world.refused("R-25.5-1", "./v/d/ryo.toml", "c");
    assert!(message.ends_with("circle: `c`, `d`, `c`"), "{message}");
}

/// A chain that would take a deep stack.
#[test]
fn a_long_circle_is_told_in_short() {
    let count = MAX_PACKAGES - 1;
    let mut world = World::of("p000 = { path = \"v/p000\" }");
    for nth in 0..count {
        let to = (nth + 1) % count;
        let name = format!("p{nth:03}");
        let toml = library(&name, &format!("p{to:03} = {{ path = \"../p{to:03}\" }}"));
        world = world.directory(&name, &format!("v/{name}"), &files(&[("ryo.toml", &toml)]));
    }
    let message = world.refused("R-25.5-1", "./v/p254/ryo.toml", "p000");
    assert!(message.len() < 200 && message.contains('…'), "{message}");
}

// ---------------------------------------------------------------------------
// What a library declares.

const SERVES: &str = "\
get \"/a\" () { \"\" }
post \"/b\" with { public: true } { \"\" }
ws \"/c\" (conn: Socket<str, str>) { }
group \"/d\" {
  get \"/e\" () { \"\" }
  group \"/f\" { get \"/g\" () { \"\" } }
}
on Added (e) { log.info(\"{e.at}\") }
job sweep() with { every: 6h, timeout: 1m } { log.info(\"\") }
job idle() with { timeout: 1m } { log.info(\"\") }
error Added { at: int }
";

#[test]
fn a_library_serves_nothing_and_runs_nothing_by_itself() {
    let of_the_rule = |reports: Vec<(String, String, String)>, file: &str| -> Vec<String> {
        let found = reports.into_iter().filter(|(rule, ..)| rule == "R-25.5-4");
        found
            .map(|(_, of, marked)| {
                assert_eq!(of, file);
                marked
            })
            .collect()
    };
    let expected = ["get", "post", "ws", "group", "on", "every"];
    // As a dependency.
    let mut ui = ui();
    ui.push(("serve/all.ryo".to_owned(), SERVES.to_owned()));
    let world = World::of(&format!("ui = {{ {ICONS} }}")).stored("ui", ICONS, &ui);
    let file = format!(".ryo/deps/{}/serve/all.ryo", hash(&ui));
    assert_eq!(of_the_rule(world.reports(), &file), expected);
    // And by itself.
    let alone: MemoryLayer = ui.iter().cloned().collect();
    let checked = check(&alone).unwrap();
    assert_eq!(of_the_rule(reports(&checked), "serve/all.ryo"), expected);
    // An application may.
    let application = World::of("").file("serve/all.ryo", SERVES);
    assert_eq!(of_the_rule(application.reports(), ""), [""; 0]);
}

/// The rules that a library alone has against it, for one file.
fn of_a_library(toml: &str, text: &str) -> Vec<String> {
    let package: MemoryLayer = [("ryo.toml", toml), ("main.ryo", text)]
        .into_iter()
        .collect();
    let checked = check(&package).unwrap();
    let found = checked
        .diagnostics
        .iter()
        .filter(|one| one.rule() == "R-25.5-4");
    let marked = |one: &ryo_base::Diagnostic| {
        let text = checked.sources.file(one.span().file).text();
        text[one.span().start() as usize..one.span().end() as usize].to_owned()
    };
    found.map(marked).collect()
}

#[test]
fn a_schedule_is_found_however_it_is_written() {
    let toml = library("ui", "");
    for (options, expected) in [
        ("with { every: 1d }", 1),
        ("with { every: cron\"0 6 * * *\", retries: 1 }", 1),
        ("with { retries: 1, every }", 1),
        ("with { every }", 1),
        ("with { every: null }", 1),
        ("with { retries: 1 }", 0),
        ("with { retries: every }", 0),
        ("with { backoff: { every: 1d } }", 0),
        // Nobody knows what is in it.
        ("with { ...options }", 0),
        ("with { ...options, every: 1d }", 1),
        ("with { }", 0),
        ("", 0),
    ] {
        let text = format!("let every = 1d\njob a() {options} {{ log.info(\"\") }}\n");
        let found = of_a_library(&toml, &text);
        assert_eq!(found, vec!["every"; expected], "{options}");
    }
}

#[test]
fn a_library_declares_everything_else() {
    let toml = library("ui", "");
    let text = "\
let one = 1
context level: int { one }
error Added { at: int }
enum Kind { a, b }
type Mark = str(1..20)
type Berth = { mark: Mark }
fn f() -> int { one }
job sweep(at: int) { log.info(\"{at}\") }
test \"f\" { expect_eq(f(), 1) }
";
    assert_eq!(of_a_library(&toml, text), [""; 0]);
}

#[test]
fn nothing_is_said_of_what_is_not_known() {
    let toml = library("ui", "");
    let route = "get \"/a\" () { \"\" }\n";
    assert_eq!(of_a_library(&toml, route), ["get"]);
    // A declaration that did not parse.
    assert_eq!(of_a_library(&toml, "private group \"/a\" { }\n"), [""; 0]);
    assert_eq!(of_a_library(&toml, "get \"/a\" ( { \"\" }\n"), [""; 0]);
    assert_eq!(
        of_a_library(&toml, "job a() with { every: } { }\n"),
        [""; 0]
    );
    // A kind that could not be read.
    for kind in ["\"library\"", "3", "\"\""] {
        assert_eq!(
            of_a_library(&toml.replace("\"lib\"", kind), route),
            [""; 0],
            "{kind}"
        );
    }
}

// ---------------------------------------------------------------------------
// The lock as a whole.

#[test]
fn a_lock_that_cannot_be_used_is_one_report() {
    let good = World::of(&format!(
        "ui = {{ path = \"vendor/ui\" }}\nicons = {{ {ICONS} }}"
    ))
    .directory("ui", "vendor/ui", &ui())
    .stored("icons", ICONS, &icons())
    .file("main.ryo", "fn f() -> str { ui.title() }\n");
    good.is_good();
    let lock = String::from_utf8(good.layer().read("ryo.lock").unwrap()).unwrap();
    for (from, to, marked) in [
        ("version = 1", "version = 2", "2"),
        ("name = \"ui\"", "name = \"icons\"", "\"icons\""),
        (
            "path = \"vendor/ui\"",
            "path = \"vendor/ui/\"",
            "\"vendor/ui/\"",
        ),
        ("sha256:", "sha1:", ""),
    ] {
        assert!(lock.contains(from), "{from}");
        let world = World {
            entries: Vec::new(),
            ..good.clone()
        };
        let world = world.file("ryo.lock", &lock.replacen(from, to, 1));
        let reports = world.reports();
        assert_eq!(reports.len(), 1, "{to}: {reports:?}");
        assert_eq!(
            (reports[0].0.as_str(), reports[0].1.as_str()),
            ("R-25.5-2", "ryo.lock")
        );
        if !marked.is_empty() {
            assert_eq!(reports[0].2, marked);
        }
        let checked = world.check();
        assert_eq!(names(&checked), ["harbour"], "nothing is loaded");
        assert_eq!(
            checked.unread_dependencies().collect::<Vec<_>>(),
            ["icons", "ui"]
        );
        // A form is wrong whatever the lock says; a short id is not looked at.
        let more = application(
            "a = { path = \".\" }\nb = { git = \"https://git.example/b\", rev = \"3f9a0c1\" }",
        );
        let mut rules = world.file("ryo.toml", &more).file("main.ryo", "").reports();
        rules.sort();
        let rules: Vec<(&str, &str)> = rules.iter().map(|one| (&*one.0, &*one.1)).collect();
        assert_eq!(rules, [("R-25.5-1", "ryo.toml"), ("R-25.5-2", "ryo.lock")]);
    }
    let mut files = good.layer();
    files.insert("ryo.lock", b"version = 1 # \xff\n".to_vec());
    let checked = check(&files).unwrap();
    assert_eq!(checked.diagnostics.len(), 1);
    assert_eq!(checked.diagnostics[0].rule(), "R-25.5-2");
}

#[test]
fn entries_that_nothing_names_do_no_harm() {
    let world = World::of("ui = { path = \"vendor/ui\" }")
        .entry(by_git("zebra", ICONS, REVISION, NO_HASH))
        .directory("ui", "vendor/ui", &ui())
        .entry(by_path("aardvark", "../aardvark", NO_HASH));
    world.is_good();
}

/// A layer that notes what is read.
struct Noted {
    files: MemoryLayer,
    read: RefCell<BTreeMap<String, usize>>,
    /// Fails for this path.
    broken: &'static str,
}

impl FileLayer for Noted {
    fn list(&self, enter: &mut dyn FnMut(&str) -> bool) -> io::Result<Vec<String>> {
        self.files.list(enter)
    }

    fn read(&self, path: &str) -> io::Result<Vec<u8>> {
        *self.read.borrow_mut().entry(path.to_owned()).or_default() += 1;
        if path == self.broken {
            return Err(io::Error::other("the disk is broken"));
        }
        self.files.read(path)
    }
}

fn noted(world: &World, broken: &'static str) -> Noted {
    Noted {
        files: world.layer(),
        read: RefCell::default(),
        broken,
    }
}

/// Whoever has no dependencies pays nothing for them, whatever lies there.
#[test]
fn the_lock_is_read_only_for_a_dependency() {
    let world = World::of("")
        .file("ryo.lock", "no lock at all")
        .file(".ryo/deps/x", "");
    world.is_good();
    let layer = noted(&world, "ryo.lock");
    check(&layer).unwrap();
    let read: Vec<String> = layer.read.into_inner().into_keys().collect();
    assert_eq!(read, ["ryo.toml"]);
}

/// The bytes that are parsed are those that were hashed: no file of a package is read twice for
/// it.
#[test]
fn every_file_of_a_package_is_read_once() {
    let world = World::of(&format!("icons = {{ {ICONS} }}\nagain = {{ {ICONS} }}")).stored(
        "icons",
        ICONS,
        &icons(),
    );
    let layer = noted(&world, "");
    let checked = check(&layer).unwrap();
    assert!(checked.diagnostics.is_empty());
    let read = layer.read.into_inner();
    assert_eq!(read.len(), 4, "{read:?}");
    assert!(read.values().all(|times| *times == 1), "{read:?}");
}

/// If the disk fails, the package has made no mistake.
#[test]
fn what_cannot_be_read_is_no_diagnostic() {
    let world = World::of("ui = { path = \"vendor/ui\" }")
        .directory("ui", "vendor/ui", &ui())
        .file("vendor/ui/picture", "");
    let error = check(&noted(&world, "ryo.lock")).unwrap_err();
    assert!(matches!(error, CheckError::Lock(_)), "{error}");
    let error = check(&noted(&world, "vendor/ui/picture")).unwrap_err();
    let CheckError::Dependency { path, .. } = &error else {
        panic!("{error}");
    };
    assert_eq!(path.as_deref(), Some("picture"));
    let text = error.to_string();
    assert!(
        text.contains("vendor/ui") && text.contains("broken"),
        "{text}"
    );
}

// ---------------------------------------------------------------------------
// What is said of what.

/// Each key that leads to a package that is refused has a report, and the
/// names say nothing more.
#[test]
fn a_mistake_is_said_at_each_key() {
    let toml = library("ui", "gone = { path = \"../gone\" }");
    let ui = files(&[("ryo.toml", &toml)]);
    let world = World::of(
        "gone = { path = \"vendor/gone\" }\nalso = { path = \"vendor/./gone\" }\n\
         ui = { path = \"vendor/ui\" }",
    )
    .directory("ui", "vendor/ui", &ui)
    .entry(by_path("gone", "vendor/gone", NO_HASH))
    .file("main.ryo", "use gone.x\nfn f() -> int { also.y() + x() }\n");
    let expected = [
        ("./vendor/ui/ryo.toml", "gone"),
        ("ryo.toml", "gone"),
        ("ryo.toml", "also"),
    ];
    let mut reports = world.reports();
    reports.sort_by(|a, b| (&a.1, &b.2).cmp(&(&b.1, &a.2)));
    let told: Vec<(&str, &str)> = reports.iter().map(|one| (&*one.1, &*one.2)).collect();
    assert_eq!(told, expected);
    assert!(reports.iter().all(|one| one.0 == "R-25.5-2"));
}

/// What the reader finds in the `ryo.toml` of a dependency is reported as for
/// the application. Without a name there is no package, and no other report.
#[test]
fn the_description_of_a_dependency_is_read_like_any() {
    let with = |from: &str, to: &str| {
        let toml = library("ui", "").replace(from, to);
        let ui = files(&[
            ("ryo.toml", &toml),
            ("main.ryo", "pub fn title() -> int { 1 }\n"),
        ]);
        World::of(&format!("ui = {{ {ICONS} }}"))
            .stored("ui", ICONS, &ui)
            .file("main.ryo", "fn f() -> int { ui.title() }\n")
    };
    for (from, to, rule, is_loaded) in [
        ("edition = \"1\"", "edition = \"7\"", "R-25.2-T1-3", true),
        ("kind = \"lib\"", "kind = \"library\"", "R-25.2-T1-2", true),
        ("name = \"ui\"\n", "", "R-25.2-T1-1", false),
        ("name = \"ui\"", "name = \"U\"", "R-25.2-T1-1", false),
    ] {
        let world = with(from, to);
        let reports = world.reports();
        assert_eq!(reports.len(), 1, "{to}: {reports:?}");
        assert_eq!(reports[0].0, rule);
        assert!(reports[0].1.starts_with(".ryo/deps/"));
        assert_eq!(
            names(&world.check()).len(),
            1 + usize::from(is_loaded),
            "{to}"
        );
    }
}

/// A package within another one, and two that lie in each other's reach, have
/// files of the same name.
#[test]
fn packages_within_each_other_do_not_collide() {
    let inner = files(&[
        ("ryo.toml", &library("inner", "")),
        ("main.ryo", "pub fn i() -> int { 1 }\n"),
    ]);
    let mut outer = files(&[("ryo.toml", &library("outer", "")), ("main.ryo", "")]);
    outer.extend(
        inner
            .iter()
            .map(|(path, text)| (format!("inner/{path}"), text.clone())),
    );
    for order in [["a", "b"], ["b", "a"]] {
        let world = World::of(&format!(
            "{} = {{ path = \"v\" }}\n{} = {{ path = \"v/inner\" }}",
            order[0], order[1]
        ))
        .directory("outer", "v", &outer)
        .directory("inner", "v/inner", &inner);
        assert_eq!(names(&world.is_good()), ["harbour", "inner", "outer"]);
    }
}

// ---------------------------------------------------------------------------
// On a disk.

fn lay(root: &Path, files: &MemoryLayer) {
    for path in files.list(&mut |_| true).unwrap() {
        let bytes = files.read(&path).unwrap();
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}

/// Every file below a directory with its bytes and the time of its last
/// change.
fn snapshot(root: &Path) -> BTreeMap<String, (Vec<u8>, std::time::SystemTime)> {
    let layer = DiskLayer::new(root);
    let paths = layer.list(&mut |_| true).unwrap().into_iter();
    paths
        .map(|path| {
            let changed = fs::metadata(root.join(&path)).unwrap().modified().unwrap();
            let bytes = layer.read(&path).unwrap();
            (path, (bytes, changed))
        })
        .collect()
}

#[test]
fn a_directory_beside_the_application_is_reached_from_its_root() {
    let world = World::of("ui = { path = \"../ui\" }")
        .entry(by_path("ui", "../ui", &hash(&ui())))
        .file("main.ryo", "fn f() -> str { ui.title() }\n");
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("harbour");
    lay(&root, &world.layer());
    lay(&directory.path().join("ui"), &ui().into_iter().collect());
    let before = snapshot(directory.path());
    let checked = check_at(&DiskLayer::new(&root), &root).unwrap();
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert_eq!(names(&checked), ["harbour", "ui"]);
    assert!(checked.sources.find("../ui/main.ryo").is_some());
    assert_eq!(
        snapshot(directory.path()),
        before,
        "a check changes nothing"
    );

    // Without a root there is no way out, and the hint says so.
    let checked = check(&DiskLayer::new(&root)).unwrap();
    let expected = [(
        "R-25.5-2".to_owned(),
        "ryo.toml".to_owned(),
        "ui".to_owned(),
    )];
    assert_eq!(reports(&checked), expected);

    fs::write(directory.path().join("ui/more"), "").unwrap();
    let checked = check_at(&DiskLayer::new(&root), &root).unwrap();
    assert_eq!(reports(&checked), expected);
    let message = checked.diagnostics[0].message();
    assert_eq!(message.matches("sha256:").count(), 2, "{message}");

    fs::remove_dir_all(directory.path().join("ui")).unwrap();
    let checked = check_at(&DiskLayer::new(&root), &root).unwrap();
    assert_eq!(reports(&checked), expected);
    fs::write(directory.path().join("ui"), "a file").unwrap();
    let checked = check_at(&DiskLayer::new(&root), &root).unwrap();
    assert_eq!(reports(&checked), expected);
}

/// What is inside is read through the layer, which may not be the disk.
#[test]
fn a_directory_inside_is_read_through_the_layer() {
    let world = World::of("ui = { path = \"vendor/ui\" }").directory("ui", "vendor/ui", &ui());
    let directory = tempfile::tempdir().unwrap();
    fs::create_dir_all(directory.path().join("vendor/ui")).unwrap();
    fs::write(directory.path().join("vendor/ui/other"), "").unwrap();
    let checked = check_at(&world.layer(), directory.path()).unwrap();
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[cfg(unix)]
#[test]
fn a_link_inside_is_not_followed() {
    use std::os::unix::fs::symlink;
    let world =
        World::of("ui = { path = \"vendor/ui\" }").entry(by_path("ui", "vendor/ui", &hash(&ui())));
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("harbour");
    lay(&root, &world.layer());
    lay(&directory.path().join("ui"), &ui().into_iter().collect());
    fs::create_dir(root.join("vendor")).unwrap();
    symlink(directory.path().join("ui"), root.join("vendor/ui")).unwrap();
    let checked = check_at(&DiskLayer::new(&root), &root).unwrap();
    let expected = (
        "R-25.5-2".to_owned(),
        "ryo.toml".to_owned(),
        "ui".to_owned(),
    );
    assert_eq!(reports(&checked), [expected]);
}

// ---------------------------------------------------------------------------
// The sources of this crate.

/// The check starts no program, because only one module of the crate can.
#[test]
fn only_one_module_starts_programs() {
    let mut found = Vec::new();
    let mut looked_at = 0;
    let layer = DiskLayer::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
    for path in layer.list(&mut |_| true).unwrap() {
        let text = String::from_utf8(layer.read(&path).unwrap()).unwrap();
        looked_at += 1;
        // Modules of tests are for tests alone, and come last in a file.
        let is_of_tests = path.ends_with("/tests.rs") || path.contains("/tests/");
        let text = text.split("#[cfg(test)]\nmod tests {").next().unwrap();
        let starts = ["process::Command", "Command::new"];
        let names_it = |line: &&str| {
            let line = line.trim_start();
            let imports = line.starts_with("use std::process::") && line.contains("Command");
            !line.starts_with("//") && (imports || starts.iter().any(|one| line.contains(one)))
        };
        if !is_of_tests && let Some(line) = text.lines().find(names_it) {
            found.push((path, line.to_owned()));
        }
    }
    assert!(looked_at > 50, "only {looked_at} files");
    let paths: Vec<&str> = found.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(paths, ["deps/git.rs"], "{found:#?}");
    // And who leads there: the command alone.
    let mut users = Vec::new();
    for path in layer.list(&mut |path| path == "deps").unwrap() {
        let text = String::from_utf8(layer.read(&path).unwrap()).unwrap();
        if text.contains("git::") {
            users.push(path);
        }
    }
    users.sort();
    assert_eq!(users, ["deps/command.rs", "deps/resolve.rs"]);
}
