//! The diagnostics of packages: which are kept, when each is checked, and what
//! is published of it. Each test drives a server through its streams.

mod client;

use client::{Client, Files, entry, uri};
use ryo_driver::check::{DiskLayer, check_at};
use ryo_driver::deps::contents_hash;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

const MANIFEST: &str = "[package]\nname = \"harbour\"\nedition = \"1\"\nkind = \"lib\"\n";

fn start() -> Client {
    Client::with(ryo_lsp::serve)
}

/// A server for an editor that has these folders open.
fn with_folders(folders: &[&str]) -> Client {
    let mut client = start();
    let folders: Vec<Value> = folders
        .iter()
        .map(|uri| json!({"uri": uri, "name": "x"}))
        .collect();
    client.initialize(json!({"capabilities": {}, "workspaceFolders": folders}));
    client
}

/// Waits until this is what is published, and nothing else has a list that is
/// not empty.
#[track_caller]
fn expect(client: &mut Client, problems: &[(&str, &[&str])]) {
    let list = |list: &[&str]| list.iter().map(|&one| one.to_owned()).collect();
    let problems = problems
        .iter()
        .map(|&(uri, all)| (uri.to_owned(), list(all)));
    let expected: BTreeMap<String, Vec<String>> = problems.collect();
    let what = format!("{expected:#?}");
    client.until(&what, |client| {
        (client.problems() == expected).then_some(())
    });
}

/// Waits until this version of a document is published, and gives its list.
#[track_caller]
fn version(client: &mut Client, uri: &str, version: i64) -> Vec<String> {
    let what = format!("version {version} of {uri}");
    let list = client.until(&what, |client| {
        let published = client.published.get(uri)?;
        (published.version == Some(version)).then(|| published.list.clone())
    });
    list.iter().map(entry).collect()
}

/// The error in `fn a() -> Boat {}`.
const BOAT: &str = "NAM0006 0:10-0:14";

fn wrong(name: &str) -> String {
    format!("fn {name}() -> Boat {{}}\n")
}

#[test]
fn a_package_with_errors_in_three_files_is_published_whole() {
    let files = Files::new(&[
        ("ryo.toml", MANIFEST),
        ("ships.ryo", "fn sail() -> Boat {}\n"),
        (
            "docks/crane.ryo",
            "fn lift(a: int) {\n    let a = 1\n    let b = c\n}\n",
        ),
        ("docks/night.ryo", "fn watch() {}\n"),
        ("docks/far/buoy.ryo", "let light = lamp\n"),
    ]);
    let mut client = with_folders(&[&files.uri("")]);
    let (ships, crane, buoy) = (
        files.uri("ships.ryo"),
        files.uri("docks/crane.ryo"),
        files.uri("docks/far/buoy.ryo"),
    );
    expect(
        &mut client,
        &[
            (&ships, &["NAM0006 0:13-0:17"]),
            (&crane, &["NAM0007 1:8-1:9", "NAM0006 2:12-2:13"]),
            (&buoy, &["NAM0006 0:12-0:16"]),
        ],
    );
    // Nobody has opened any of them, so there is no version to speak of, and
    // nothing is said of the file that has no errors.
    assert_eq!(client.count("textDocument/publishDiagnostics"), 3);
    let mut all = client.published.values();
    assert!(all.all(|one| one.version.is_none()));
    // By path.
    let is_list =
        |one: &&client::Received| one.message["method"] == "textDocument/publishDiagnostics";
    let order: Vec<&Value> = client
        .all
        .iter()
        .filter(is_list)
        .map(|one| &one.message["params"]["uri"])
        .collect();
    assert_eq!(order, [&crane, &buoy, &ships]);
    client.shut_down();
}

#[test]
fn no_error_is_left_out_however_many_there_are() {
    const MANY: usize = 3000;
    let text: String = (0..MANY).map(|one| wrong(&format!("a{one}"))).collect();
    let files = Files::new(&[("ryo.toml", MANIFEST), ("a.ryo", &text)]);
    let mut client = with_folders(&[&files.uri("")]);
    let a = files.uri("a.ryo");
    let lines = client.until("the errors", |client| {
        let list = client.problems().remove(&a)?;
        let line = |one: &String| one.split([' ', ':']).nth(1)?.parse::<usize>().ok();
        list.iter().map(line).collect::<Option<Vec<usize>>>()
    });
    assert_eq!(lines, (0..MANY).collect::<Vec<usize>>());
    client.shut_down();
}

#[test]
fn a_diagnostic_has_all_that_the_check_says() {
    let files = Files::new(&[
        ("ryo.toml", MANIFEST),
        ("a.ryo", "private let hold = 1\nlet max = 2\n"),
        (
            "b.ryo",
            "fn b(n: int) -> bool {\n  let n = 1\n  n > hold\n}\n",
        ),
    ]);
    let root = files.uri("");
    let range = |line: u32, start: u32, end: u32| json!({"start": {"line": line, "character": start}, "end": {"line": line, "character": end}});
    for related in [true, false] {
        let mut client = start();
        let publish = json!({"relatedInformation": related});
        client.initialize(json!({
            "capabilities": {"textDocument": {"publishDiagnostics": publish}},
            "rootUri": root,
        }));
        let (a, b) = (files.uri("a.ryo"), files.uri("b.ryo"));
        client.until("both files", |client| {
            (client.problems().len() == 2).then_some(())
        });
        let checked =
            ryo_driver::check(&ryo_driver::check::DiskLayer::new(files.path(""))).unwrap();
        let said: Vec<(&str, &[String])> = checked
            .diagnostics
            .iter()
            .map(|one| (one.message(), one.hints()))
            .collect();
        let text = |place: usize| {
            let (message, hints) = said[place];
            hints.iter().fold(message.to_owned(), |text, hint| {
                format!("{text}\nhint: {hint}")
            })
        };
        // The warning about a name of the library.
        let warning = &client.published[&a].list;
        assert_eq!(warning.len(), 1, "{warning:?}");
        assert_eq!(warning[0]["severity"], 2);
        assert_eq!(warning[0]["range"], range(1, 4, 7));
        assert_eq!(warning[0]["message"], text(0));
        let mut twice = json!({
            "range": range(1, 6, 7), "severity": 1, "code": "NAM0007", "source": "ryo", "message": text(1),
        });
        let mut hidden = json!({
            "range": range(2, 6, 10), "severity": 1, "code": "NAM0009", "source": "ryo", "message": text(2),
        });
        if related {
            let messages: Vec<&str> = checked.diagnostics[1..]
                .iter()
                .map(|one| &*one.related()[0].message)
                .collect();
            twice["relatedInformation"] =
                json!([{"location": {"uri": b, "range": range(0, 5, 6)}, "message": messages[0]}]);
            hidden["relatedInformation"] = json!([{"location": {"uri": a, "range": range(0, 12, 16)}, "message": messages[1]}]);
        }
        let mut found = client.published[&b].list.clone();
        // Which code it is has nothing to do with this test.
        hidden["code"] = found[1]["code"].take();
        found[1]["code"] = hidden["code"].clone();
        assert_eq!(found, [twice, hidden]);
        assert!(text(1).contains("\nhint: "));
        client.shut_down();
    }
}

/// The directories below `group` of the suite that are the `package/` of a case.
fn packages_of(group: &str) -> Vec<PathBuf> {
    let suite = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance");
    let mut packages = Vec::new();
    let mut directories = vec![suite.join(group).canonicalize().unwrap()];
    while let Some(directory) = directories.pop() {
        if directory.join("case.toml").is_file() {
            packages.push(directory.join("package"));
            continue;
        }
        let entries = std::fs::read_dir(directory).unwrap();
        let entries = entries.map(|entry| entry.unwrap().path());
        directories.extend(entries.filter(|path| path.is_dir()));
    }
    packages.sort();
    packages
}

/// The path without `.` and `..`.
fn plain(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for one in path.components() {
        match one {
            Component::CurDir => {}
            Component::ParentDir => {
                plain.pop();
            }
            one => plain.push(one),
        }
    }
    plain
}

/// What `ryo check` finds in the package at `root`: the codes and messages, in
/// their order, by the URIs of the files. A file that it read under two names
/// has each once, in an order that is not said.
fn checked(root: &Path) -> BTreeMap<String, (usize, Vec<String>)> {
    let checked = check_at(&DiskLayer::new(root), root).unwrap();
    let mut found: BTreeMap<String, (BTreeSet<&str>, Vec<String>)> = BTreeMap::new();
    for one in &checked.diagnostics {
        let name = checked.sources.file(one.span().file).name();
        let (names, list) = found.entry(uri(&plain(&root.join(name)))).or_default();
        names.insert(name);
        let hints = one.hints().iter().map(|hint| format!("\nhint: {hint}"));
        let place = one.span().range;
        let (place, hints) = (place.start(), hints.collect::<String>());
        list.push(format!(
            "{place} {} {}{hints}",
            one.code().id(),
            one.message()
        ));
    }
    let found = found.into_iter().map(|(uri, (names, mut list))| {
        if names.len() > 1 {
            list.sort();
            list.dedup();
        }
        let list = list
            .iter()
            .map(|one| one.split_once(' ').unwrap().1.to_owned());
        (uri, (names.len(), list.collect()))
    });
    found.collect()
}

/// Opens the packages one after the other, and compares what is published with
/// what is checked. Gives the number of files that were read under two names.
fn compare(packages: &[PathBuf]) -> usize {
    let mut twice = 0;
    for package in packages {
        let mut expected = checked(package);
        // Something is open, for a folder without a `ryo.toml` is no package.
        let mut client = with_folders(&[&uri(package)]);
        let open = uri(&package.join("a/b/none.txt"));
        client.open(&open, 1, "");
        version(&mut client, &open, 1);
        let published = client
            .published
            .iter()
            .filter(|(_, one)| !one.list.is_empty());
        let mut found = BTreeMap::new();
        for (uri, one) in published {
            let text = |one: &Value, key: &str| one[key].as_str().unwrap().to_owned();
            let list = one.list.iter();
            let list = list.map(|one| format!("{} {}", text(one, "code"), text(one, "message")));
            let mut list: Vec<String> = list.collect();
            let mut names = 1;
            if let Some((several @ 2.., expected)) = expected.get_mut(uri) {
                names = *several;
                twice += 1;
                list.sort();
                expected.sort();
            }
            found.insert(uri.clone(), (names, list));
        }
        assert_eq!(found, expected, "{}", package.display());
        client.shut_down();
    }
    twice
}

#[test]
fn every_package_of_the_suite_is_published_as_it_is_checked() {
    let packages = packages_of("29-tools/check");
    assert!(packages.len() > 20, "{}", packages.len());
    compare(&packages);
}

#[test]
fn every_package_with_dependencies_is_published_as_it_is_checked() {
    let packages = packages_of("25-config/deps");
    assert!(packages.len() > 100, "{}", packages.len());
    // Four at once, for each is a server that waits a while before it checks.
    let parts = packages.chunks(packages.len().div_ceil(4));
    std::thread::scope(|scope| {
        for part in parts {
            scope.spawn(|| compare(part));
        }
    });
}

#[test]
fn a_file_that_is_read_under_two_names_has_one_list() {
    let base = UI.replace("\"ui\"", "\"base\"");
    let files = Files::new(&[
        ("app/ryo.toml", &using("../ui")),
        ("app/main.ryo", ""),
        // The package reads this as a file of its own.
        ("app/vendor/base/ryo.toml", &base),
        ("app/vendor/base/b.ryo", &wrong("width")),
        // And this leads to it another way.
        (
            "ui/ryo.toml",
            &format!("{UI}\n[dependencies]\nbase = {{ path = \"../app/vendor/base\" }}\n"),
        ),
    ]);
    let entries = [
        locked(&files, "base", "app/vendor/base", "../app/vendor/base"),
        locked(&files, "ui", "ui", "../ui"),
    ];
    files.write(
        "app/ryo.lock",
        &format!("version = 1\n{}", entries.concat()),
    );
    assert_eq!(compare(&[files.path("app")]), 1);
}

/// `ryo.toml` of a library with one dependency.
fn using(path: &str) -> String {
    format!("{MANIFEST}\n[dependencies]\nui = {{ path = \"{path}\" }}\n")
}

/// The entry of `ryo.lock` for a package, as it is on the disk now.
fn locked(files: &Files, name: &str, directory: &str, path: &str) -> String {
    let hash = contents_hash(&DiskLayer::new(files.path(directory))).unwrap();
    format!("\n[[package]]\nname = \"{name}\"\npath = \"{path}\"\nhash = \"sha256:{hash}\"\n")
}

/// `ryo.lock` of a package with the dependency `ui` alone.
fn lock(files: &Files, directory: &str, path: &str) -> String {
    format!("version = 1\n{}", locked(files, "ui", directory, path))
}

const UI: &str = "[package]\nname = \"ui\"\nedition = \"1\"\nkind = \"lib\"\n";

#[test]
fn a_mistake_in_a_dependency_inside_of_the_package_is_said_once_in_its_file() {
    let files = Files::new(&[
        ("ryo.toml", &using("vendor/ui")),
        ("vendor/ui/ryo.toml", UI),
        ("vendor/ui/a.ryo", &wrong("a")),
    ]);
    files.write("ryo.lock", &lock(&files, "vendor/ui", "vendor/ui"));
    let found = checked(&files.path(""));
    let a = files.uri("vendor/ui/a.ryo");
    assert_eq!(found.keys().collect::<Vec<_>>(), [&a]);
    // Under the folder there is one package, and with the document open two.
    let mut client = with_folders(&[&files.uri("")]);
    expect(&mut client, &[(&a, &[BOAT])]);
    client.open(&a, 1, &wrong("a"));
    assert_eq!(version(&mut client, &a, 1), [BOAT]);
    expect(&mut client, &[(&a, &[BOAT])]);
    client.shut_down();
}

#[test]
fn a_dependency_beside_the_package_is_checked_with_it() {
    let files = Files::new(&[
        ("app/ryo.toml", &using("../ui")),
        (
            "app/main.ryo",
            "use ui\n\nfn main() -> int { ui.width() }\n",
        ),
        ("ui/ryo.toml", UI),
        ("ui/ui.ryo", "pub fn width() -> int { 1 }\n"),
    ]);
    files.write("app/ryo.lock", &lock(&files, "ui", "../ui"));
    assert_eq!(checked(&files.path("app")), BTreeMap::new());
    let (manifest, ui) = (files.uri("app/ryo.toml"), files.uri("ui/ui.ryo"));
    let main = files.uri("app/main.ryo");
    let mut client = with_folders(&[&files.uri("app")]);
    client.open(&main, 1, "use ui\n\nfn main() -> int { ui.width() }\n");
    assert_eq!(version(&mut client, &main, 1), [""; 0]);

    // It changes, and it is no longer what the lock says. The package that is
    // kept is not the one that changed.
    files.write("ui/ui.ryo", &wrong("width"));
    client.watched(&[&ui]);
    expect(&mut client, &[(&manifest, &["DEP0017 6:0-6:2"])]);

    // The lock says so too, and what is wrong is wrong in its file, which is
    // below no folder. Nobody has it open.
    files.write("app/ryo.lock", &lock(&files, "ui", "../ui"));
    client.watched(&[&files.uri("app/ryo.lock")]);
    let boat = "NAM0006 0:14-0:18";
    let found = checked(&files.path("app"));
    assert!(found.contains_key(&ui), "{found:?}");
    client.until("the mistake in the other package", |client| {
        (client.problems().get(&ui)? == &[boat]).then_some(())
    });
    assert!(!client.problems().contains_key(&manifest));

    // With the document open its own package says the same, and it is there once.
    client.open(&ui, 1, &wrong("width"));
    assert_eq!(version(&mut client, &ui, 1), [boat]);

    // What the application has found is in the file, and here is another text.
    client.change(&ui, 2, &format!("// x\n{}", wrong("width")));
    assert_eq!(version(&mut client, &ui, 2), ["NAM0006 1:14-1:18"]);
    client.change(&ui, 3, "pub fn width() -> int { 1 }\n");
    assert_eq!(version(&mut client, &ui, 3), [""; 0]);
    // It is still in the file.
    client.close(&ui);
    client.until("the mistake in the file", |client| {
        (client.problems().get(&ui)? == &[boat]).then_some(())
    });
    client.open(&ui, 4, "pub fn width() -> int { 1 }\n");
    assert_eq!(version(&mut client, &ui, 4), [""; 0]);

    // All is well again, and nothing stays behind.
    files.write("ui/ui.ryo", "pub fn width() -> int { 1 }\n");
    files.write("app/ryo.lock", &lock(&files, "ui", "../ui"));
    client.watched(&[&ui, &files.uri("app/ryo.lock")]);
    client.close(&ui);
    expect(&mut client, &[]);
    client.shut_down();
}

/// The codes of what `ryo check` finds in the package at `root`, by the URIs of
/// the files.
fn codes(root: &Path) -> BTreeMap<String, Vec<String>> {
    let code = |one: &String| one.split(' ').next().unwrap().to_owned();
    let found = checked(root).into_iter();
    found
        .map(|(uri, (_, list))| (uri, list.iter().map(code).collect()))
        .collect()
}

/// Waits until the codes that are published are those that `ryo check` gives.
#[track_caller]
fn expect_codes(client: &mut Client, root: &Path) -> BTreeMap<String, Vec<String>> {
    let expected = codes(root);
    let code = |one: &String| one.split(' ').next().unwrap().to_owned();
    client.until(&format!("{expected:#?}"), |client| {
        let found = client.problems().into_iter();
        let found: BTreeMap<String, Vec<String>> = found
            .map(|(uri, list)| (uri, list.iter().map(code).collect()))
            .collect();
        (found == expected).then_some(())
    });
    expected
}

#[test]
fn a_dependency_beside_the_package_can_come_and_go() {
    let files = Files::new(&[
        ("app/ryo.toml", &using("../ui")),
        ("app/main.ryo", "fn main() {}\n"),
    ]);
    let make = || {
        files.write("ui/ryo.toml", UI);
        files.write("ui/ui.ryo", &wrong("width"));
    };
    make();
    files.write("app/ryo.lock", &lock(&files, "ui", "../ui"));
    let (app, ui) = (files.path("app"), files.uri("ui/ui.ryo"));
    std::fs::remove_dir_all(files.path("ui")).unwrap();
    let mut client = with_folders(&[&files.uri("app")]);
    // It is not there.
    let none = expect_codes(&mut client, &app);
    assert_eq!(
        none.keys().collect::<Vec<_>>(),
        [&files.uri("app/ryo.toml")]
    );
    // It comes, and nothing else is said to have changed.
    make();
    client.watched(&[&files.uri("ui")]);
    let right = expect_codes(&mut client, &app);
    assert_eq!(right.keys().collect::<Vec<_>>(), [&ui]);
    // `ryo.toml` cannot be read any more, then it can, and then it has another
    // dependency, which is none.
    for (manifest, says_ui) in [
        (format!("{}[", using("../ui")), false),
        (using("../ui"), true),
        (MANIFEST.to_owned(), false),
    ] {
        files.write("app/ryo.toml", &manifest);
        client.watched(&[&files.uri("app/ryo.toml")]);
        let found = expect_codes(&mut client, &app);
        assert_eq!(found.contains_key(&ui), says_ui, "{manifest}");
    }
    client.shut_down();
}

#[test]
fn two_packages_have_one_dependency() {
    let files = Files::new(&[
        ("a/ryo.toml", &using("../ui")),
        ("a/main.ryo", ""),
        ("b/ryo.toml", &using("../ui")),
        ("b/main.ryo", ""),
        ("ui/ryo.toml", UI),
        ("ui/ui.ryo", &wrong("width")),
    ]);
    let ui = files.uri("ui/ui.ryo");
    let put = |text: &str| {
        files.write("ui/ui.ryo", text);
        for one in ["a/ryo.lock", "b/ryo.lock"] {
            files.write(one, &lock(&files, "ui", "../ui"));
        }
    };
    put(&wrong("width"));
    let mut client = with_folders(&[&files.uri("a"), &files.uri("b")]);
    let boat: &[&str] = &["NAM0006 0:14-0:18"];
    expect(&mut client, &[(&ui, boat)]);
    // Neither lock is right any more. Both are told.
    files.write("ui/ui.ryo", "");
    client.watched(&[&ui]);
    let (a, b) = (files.uri("a/ryo.toml"), files.uri("b/ryo.toml"));
    let stale: &[&str] = &["DEP0017 6:0-6:2"];
    expect(&mut client, &[(&a, stale), (&b, stale)]);
    put(&wrong("width"));
    client.watched(&[&ui, &files.uri("a/ryo.lock"), &files.uri("b/ryo.lock")]);
    expect(&mut client, &[(&ui, boat)]);
    client.shut_down();
}

#[test]
fn a_dependency_says_from_its_own_place_where_the_next_one_is() {
    let on_base = format!("{UI}\n[dependencies]\nbase = {{ path = \"../base\" }}\n");
    let base = UI.replace("\"ui\"", "\"base\"");
    let files = Files::new(&[
        ("apps/one/ryo.toml", &using("../../libs/ui")),
        ("apps/one/main.ryo", ""),
        ("libs/ui/ryo.toml", &on_base),
        ("libs/base/ryo.toml", &base),
        ("libs/base/b.ryo", ""),
    ]);
    let put = || {
        let entries = [
            locked(&files, "base", "libs/base", "../../libs/base"),
            locked(&files, "ui", "libs/ui", "../../libs/ui"),
        ];
        files.write(
            "apps/one/ryo.lock",
            &format!("version = 1\n{}", entries.concat()),
        );
    };
    put();
    let mut client = with_folders(&[&files.uri("apps/one")]);
    expect(&mut client, &[]);
    // Nothing but this is said to have changed.
    files.write("libs/base/b.ryo", &wrong("width"));
    put();
    let b = files.uri("libs/base/b.ryo");
    client.watched(&[&b]);
    expect(&mut client, &[(&b, &["NAM0006 0:14-0:18"])]);
    client.shut_down();
}

#[test]
fn what_two_packages_say_of_their_dependency_is_all_there() {
    // It needs another package. One lock does not have that at all, and the
    // other one has it with an old hash.
    let on_base = format!("\u{feff}{UI}\n[dependencies]\nbase = {{ path = \"../base\" }}\n");
    let base = UI.replace("\"ui\"", "\"base\"");
    let files = Files::new(&[
        ("a/ryo.toml", &using("../ui")),
        ("a/main.ryo", ""),
        ("b/ryo.toml", &using("../ui")),
        ("b/main.ryo", ""),
        ("ui/ryo.toml", &on_base),
        ("base/ryo.toml", &base),
    ]);
    let ui = locked(&files, "ui", "ui", "../ui");
    files.write("a/ryo.lock", &format!("version = 1\n{ui}"));
    let old = locked(&files, "base", "base", "../base");
    files.write("b/ryo.lock", &format!("version = 1\n{old}{ui}"));
    files.write("base/new.ryo", "");
    let mut client = with_folders(&[&files.uri("a"), &files.uri("b")]);
    let place = "6:0-6:4";
    let both = ["DEP0010", "DEP0017"].map(|code| format!("{code} {place}"));
    let both: Vec<&str> = both.iter().map(String::as_str).collect();
    let manifest = files.uri("ui/ryo.toml");
    expect(&mut client, &[(&manifest, &both)]);
    // Its own package has no lock and adds that. The mark makes it no other text.
    client.open(&manifest, 1, &on_base);
    let all = ["DEP0009 6:0-6:4", both[0], both[1]];
    assert_eq!(version(&mut client, &manifest, 1), all);
    client.shut_down();
}

#[test]
fn the_editor_may_have_another_text_of_a_dependency_though_nobody_typed() {
    // It takes the mark away, and gives all lines one end.
    let on_disk = "\u{feff}// one\r\n// two\nfn width() -> Boat {}\n";
    let in_editor = "// one\r\n// two\r\nfn width() -> Boat {}\r\n";
    let files = Files::new(&[
        ("ryo.toml", &using("vendor/ui")),
        ("vendor/ui/ryo.toml", UI),
        ("vendor/ui/a.ryo", on_disk),
    ]);
    files.write("ryo.lock", &lock(&files, "vendor/ui", "vendor/ui"));
    let a = files.uri("vendor/ui/a.ryo");
    let boat: &[&str] = &["NAM0006 2:14-2:18"];
    let mut client = with_folders(&[&files.uri("")]);
    expect(&mut client, &[(&a, boat)]);
    client.open(&a, 1, in_editor);
    assert_eq!(version(&mut client, &a, 1), boat);
    // What it is not said of is `ryo.toml`: the dependency is as the lock has it.
    files.write("b.ryo", "fn b() -> Boat {}\n");
    client.watched(&[&files.uri("b.ryo")]);
    let b = files.uri("b.ryo");
    expect(&mut client, &[(&a, boat), (&b, &["NAM0006 0:10-0:14"])]);
    // Not even with something typed, before it is saved.
    client.change(&a, 2, "");
    assert_eq!(version(&mut client, &a, 2), [""; 0]);
    files.write("b.ryo", "");
    client.watched(&[&b]);
    expect(&mut client, &[]);
    client.shut_down();
}

#[test]
fn a_mark_is_counted_as_the_editor_has_it() {
    let marked = format!("\u{feff}{}", wrong("width"));
    let files = Files::new(&[
        ("app/ryo.toml", &using("../ui")),
        ("app/main.ryo", ""),
        ("ui/ryo.toml", UI),
        ("ui/ui.ryo", &marked),
    ]);
    files.write("app/ryo.lock", &lock(&files, "ui", "../ui"));
    let ui = files.uri("ui/ui.ryo");
    let mut client = with_folders(&[&files.uri("app")]);
    expect(&mut client, &[(&ui, &["NAM0006 0:14-0:18"])]);
    // The application has looked before the document was open, and its package
    // after that. Both mean one place.
    client.open(&ui, 1, &marked);
    assert_eq!(version(&mut client, &ui, 1), ["NAM0006 0:15-0:19"]);
    client.open(&ui, 2, &wrong("width"));
    assert_eq!(version(&mut client, &ui, 2), ["NAM0006 0:14-0:18"]);
    client.shut_down();
}

/// A right package of the suite with a dependency that was fetched, and the
/// directory of that.
fn with_a_copy() -> (PathBuf, PathBuf) {
    let group = "25-config/deps";
    let is_right = |package: &&PathBuf| {
        let fetched = package.join(".ryo/deps");
        fetched.is_dir() && checked(package).is_empty()
    };
    let packages = packages_of(group);
    let package = packages.iter().find(is_right).expect("a right package");
    let copy = std::fs::read_dir(package.join(".ryo/deps")).unwrap().next();
    let copy = copy.unwrap().unwrap().path();
    (package.clone(), copy)
}

#[test]
fn what_was_fetched_is_read_from_the_disk() {
    let (package, copy) = with_a_copy();
    let (manifest, other) = (uri(&copy.join("ryo.toml")), uri(&copy.join("new.ryo")));
    let text = std::fs::read_to_string(copy.join("ryo.toml")).unwrap();
    let mut client = with_folders(&[&uri(&package)]);
    client.open(&manifest, 1, &text.replace('\n', "\r\n"));
    client.open(&other, 1, "// new\n");
    assert_eq!(version(&mut client, &other, 1), [""; 0]);
    // Not what the lock has, and it does not matter.
    client.watched(&[&uri(&package.join("ryo.toml"))]);
    client.until("both checks", |client| {
        (client.count("window/logMessage") >= 2).then_some(())
    });
    expect(&mut client, &[]);
    client.shut_down();
}

/// The directories that the client is asked to watch now: those of the
/// registrations that were not taken back. Each is watched itself, too.
fn watched(client: &Client) -> BTreeSet<String> {
    let mut all: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut gone: BTreeSet<Option<u32>> = BTreeSet::new();
    for one in &client.all {
        let (method, params) = (&one.message["method"], &one.message["params"]);
        if method == "client/registerCapability" {
            for one in params["registrations"].as_array().unwrap() {
                let watchers = one["registerOptions"]["watchers"].as_array().unwrap();
                for one in watchers.iter().filter(|one| one["globPattern"].is_object()) {
                    // All that happens inside. Of the directory itself, that it
                    // is made or deleted.
                    let kind = match one["globPattern"]["pattern"] == "**/*" {
                        true => Value::Null,
                        false => json!(1 | 4),
                    };
                    assert_eq!(one["kind"], kind);
                }
                let watchers = watchers.iter().map(|one| &one["globPattern"]);
                let text = |one: &Value| one.as_str().unwrap().to_owned();
                let watchers = watchers.filter(|one| one.is_object());
                let watchers = watchers.map(|one| (text(&one["baseUri"]), text(&one["pattern"])));
                let (inside, itself): (Vec<_>, Vec<_>) = watchers.partition(|one| one.1 == "**/*");
                let inside: Vec<String> = inside.into_iter().map(|one| one.0).collect();
                let itself: Vec<String> = itself
                    .iter()
                    .map(|(directory, name)| format!("{directory}/{name}"))
                    .collect();
                assert_eq!(inside, itself);
                let id = one["id"].as_str().unwrap().to_owned();
                // The one before is taken back after that, or there was a moment
                // without any.
                let number = |id: &str| id.rsplit_once('-')?.1.parse::<u32>().ok();
                let before = number(&id).map(|number| number - 1);
                assert!(before.is_none_or(|before| !gone.contains(&Some(before))));
                assert!(all.insert(id, inside).is_none(), "an id twice");
            }
        }
        if method == "client/unregisterCapability" {
            for one in params["unregisterations"].as_array().unwrap() {
                assert_eq!(one["method"], "workspace/didChangeWatchedFiles");
                let id = one["id"].as_str().unwrap();
                assert!(all.remove(id).is_some(), "it was never registered");
                gone.insert(id.rsplit_once('-').and_then(|(_, id)| id.parse().ok()));
            }
        }
    }
    all.into_values().flatten().collect()
}

/// A server for an editor that has a folder open and can watch files. The flag
/// says whether it knows patterns that begin from a directory.
fn watching(folder: &str, relative: bool) -> Client {
    watching_with(start(), folder, relative)
}

/// The same for one that has not begun yet.
fn watching_with(mut client: Client, folder: &str, relative: bool) -> Client {
    let can = json!({"dynamicRegistration": true, "relativePatternSupport": relative});
    let can = json!({"workspace": {"didChangeWatchedFiles": can}});
    let folder = json!({"uri": folder, "name": "x"});
    client.initialize(json!({"capabilities": can, "workspaceFolders": [folder]}));
    client
}

/// The patterns of the last registration, and from where they are.
fn patterns(client: &Client) -> Option<Vec<(String, String)>> {
    let is_it = |one: &&client::Received| one.message["method"] == "client/registerCapability";
    let last = client.all.iter().rfind(is_it)?;
    let last = &last.message["params"]["registrations"][0]["registerOptions"]["watchers"];
    let pattern = |one: &Value| {
        let one = &one["globPattern"];
        Some((
            one["baseUri"].as_str()?.into(),
            one["pattern"].as_str()?.into(),
        ))
    };
    last.as_array()?.iter().map(pattern).collect()
}

#[test]
fn a_directory_is_watched_from_the_one_around_it_too() {
    let files = Files::new(&[
        ("app/ryo.toml", &using("../u[i]*{x}")),
        ("app/main.ryo", ""),
    ]);
    let mut client = watching(&files.uri("app"), true);
    let found = client.until("the patterns", patterns);
    let expected = [
        (files.uri("u[i]*{x}"), "**/*".to_owned()),
        (
            files.uri("").trim_end_matches('/').to_owned(),
            "u[[]i][*][{]x[}]".to_owned(),
        ),
    ];
    assert_eq!(found, expected);
    client.shut_down();
}

#[test]
fn what_is_typed_is_watched_when_it_is_saved() {
    let files = Files::new(&[
        ("app/ryo.toml", &using("../ui")),
        ("app/main.ryo", ""),
        ("ui/ryo.toml", UI),
        ("other/ryo.toml", UI),
    ]);
    let manifest = files.uri("app/ryo.toml");
    let mut client = watching(&files.uri("app"), true);
    let is = |name: &str| BTreeSet::from([files.uri(name)]);
    let ui = is("ui");
    client.until("the first", |client| (watched(client) == ui).then_some(()));
    client.open(&manifest, 1, &using("../ui"));
    version(&mut client, &manifest, 1);
    client.change(&manifest, 2, &using("../oth"));
    version(&mut client, &manifest, 2);
    assert_eq!(watched(&client), ui);
    // Nobody types the name of a package by chance.
    client.change(&manifest, 3, &using("../other"));
    version(&mut client, &manifest, 3);
    let both = BTreeSet::from(["ui", "other"].map(|one| files.uri(one)));
    client.until("both", |client| (watched(client) == both).then_some(()));
    // This editor does not show the mark that it leaves in the file.
    let marked = format!("\u{feff}{}", using("../other"));
    files.write("app/ryo.toml", &marked);
    client.save(&manifest);
    let other = is("other");
    client.until("the last", |client| {
        (watched(client) == other).then_some(())
    });
    // Three that the editor has asked for, and that of every package.
    assert_eq!(client.count("client/registerCapability"), 4);
    client.shut_down();
}

#[test]
fn what_is_only_open_is_watched_like_what_is_saved() {
    let files = Files::new(&[("app/ryo.toml", MANIFEST), ("app/main.ryo", "")]);
    let manifest = files.uri("app/ryo.toml");
    let mut client = watching(&files.uri("app"), true);
    let text = using("../none");
    client.open(&manifest, 1, &text);
    version(&mut client, &manifest, 1);
    assert_eq!(watched(&client), BTreeSet::new());
    // The file has a mark and ends of lines of three kinds. The editor makes one
    // of them all, and shows no mark.
    let mut ends = ["\r\n", "\n", "\r"].iter().cycle();
    let lines = text
        .lines()
        .map(|line| line.to_owned() + ends.next().unwrap());
    let saved = format!("\u{feff}{}", lines.collect::<String>());
    files.write("app/ryo.toml", &saved);
    client.watched(&[&manifest]);
    let none = BTreeSet::from([files.uri("none")]);
    client.until("what is saved", |client| {
        (watched(client) == none).then_some(())
    });
    client.shut_down();
}

#[test]
fn what_a_dependency_names_is_saved_whatever_is_typed_in_the_package() {
    let files = Files::new(&[
        ("app/ryo.toml", &using("../ui")),
        ("app/main.ryo", ""),
        ("ui/ryo.toml", UI),
    ]);
    files.write("app/ryo.lock", &lock(&files, "ui", "../ui"));
    let manifest = files.uri("app/ryo.toml");
    let mut client = watching(&files.uri("app"), true);
    client.open(&manifest, 1, &format!("# typed\n{}", using("../ui")));
    version(&mut client, &manifest, 1);
    let next = "\n[dependencies]\noak = { path = \"../oak\" }\n";
    files.write("ui/ryo.toml", &format!("{UI}{next}"));
    files.write("app/ryo.lock", &lock(&files, "ui", "../ui"));
    client.watched(&[&files.uri("ui/ryo.toml"), &files.uri("app/ryo.lock")]);
    let both = BTreeSet::from(["ui", "oak"].map(|one| files.uri(one)));
    client.until("both", |client| (watched(client) == both).then_some(()));
    client.shut_down();
}

#[test]
fn a_dependency_inside_of_the_package_can_come_as_a_whole() {
    let files = Files::new(&[
        ("app/ryo.toml", &using("vendor/ui")),
        ("app/main.ryo", ""),
        ("ui/ryo.toml", UI),
        ("ui/ui.ryo", ""),
    ]);
    files.write("app/ryo.lock", &lock(&files, "ui", "vendor/ui"));
    // An answer would ask for a check that sees it too.
    let mut client = start();
    client.polite = false;
    let mut client = watching_with(client, &files.uri("app"), true);
    let expected = BTreeSet::from([files.uri("app/vendor/ui")]);
    client.until("where it has to be", |client| {
        (watched(client) == expected).then_some(())
    });
    expect(
        &mut client,
        &[(&files.uri("app/ryo.toml"), &["DEP0013 6:0-6:2"])],
    );
    std::fs::create_dir(files.path("app/vendor")).unwrap();
    std::fs::rename(files.path("ui"), files.path("app/vendor/ui")).unwrap();
    client.watched(&[&files.uri("app/vendor/ui")]);
    expect(&mut client, &[]);
    client.shut_down();
}

#[test]
fn what_happens_before_the_client_watches_is_not_lost() {
    let files = Files::new(&[
        ("app/ryo.toml", &using("../ui")),
        ("app/main.ryo", ""),
        ("ui/ryo.toml", UI),
        ("ui/ui.ryo", ""),
    ]);
    let put = || files.write("app/ryo.lock", &lock(&files, "ui", "../ui"));
    put();
    let mut client = start();
    client.polite = false;
    let mut client = watching_with(client, &files.uri("app"), true);
    client.until("the patterns", patterns);
    expect(&mut client, &[]);
    // Nobody sees this happen.
    files.write("ui/ui.ryo", &wrong("width"));
    put();
    client.send(&json!({"jsonrpc": "2.0", "id": "ryo-watch-1", "result": null}));
    let ui = files.uri("ui/ui.ryo");
    expect(&mut client, &[(&ui, &["NAM0006 0:14-0:18"])]);
    client.shut_down();
}

#[test]
fn what_was_fetched_is_not_watched_by_itself() {
    let (package, copy) = with_a_copy();
    let mut client = watching(&uri(&package), true);
    let other = uri(&copy.join("new.ryo"));
    client.open(&other, 1, "// new\n");
    version(&mut client, &other, 1);
    client.watched(&[&uri(&package.join("ryo.toml"))]);
    client.until("both checks", |client| {
        (client.count("window/logMessage") >= 2).then_some(())
    });
    client.close(&other);
    expect(&mut client, &[]);
    assert_eq!(watched(&client), BTreeSet::new());
    client.shut_down();
}

#[test]
fn a_package_that_is_only_open_ends_when_it_is_closed() {
    let files = Files::new(&[
        ("ryo.toml", &using("isle")),
        ("a.ryo", ""),
        ("isle/c.ryo", ""),
    ]);
    let mut client = with_folders(&[&files.uri("")]);
    let (manifest, c) = (files.uri("isle/ryo.toml"), files.uri("isle/c.ryo"));
    client.open(&manifest, 1, UI);
    // Two versions, for it is its own package that says which.
    client.open(&c, 1, "");
    version(&mut client, &c, 1);
    client.change(&c, 2, &wrong("width"));
    assert_eq!(version(&mut client, &c, 2), ["NAM0006 0:14-0:18"]);
    client.close(&manifest);
    // The package around has not seen this text. Then it does, for the file is
    // one of its own now.
    client.until("nothing to say of it", |client| {
        let last = client.published.get(&c)?;
        (last.version.is_none() && last.list.is_empty()).then_some(())
    });
    assert_eq!(version(&mut client, &c, 2), ["NAM0006 0:14-0:18"]);
    client.shut_down();
}

#[test]
fn what_is_open_counts_wherever_it_lies() {
    let files = Files::new(&[("ryo.toml", MANIFEST)]);
    let mut client = with_folders(&[&files.uri("")]);
    // A program for repositories makes this one, and somebody writes in it.
    let note = files.uri(".git/note.ryo");
    client.open(&note, 1, "");
    version(&mut client, &note, 1);
    client.change(&note, 2, "//");
    version(&mut client, &note, 2);
    client.shut_down();
}

#[test]
fn a_chain_of_dependencies_inside_of_the_package_is_read_from_the_disk() {
    // Each is known only when the one before has been read from the disk: what
    // somebody types there says nothing of it.
    let on = |name: &str, next: &str| {
        let next = format!("\n[dependencies]\n{next} = {{ path = \"{next}\" }}\n");
        format!("{}{next}", UI.replace("\"ui\"", &format!("\"{name}\"")))
    };
    let c = UI.replace("\"ui\"", "\"c\"");
    let files = Files::new(&[
        (
            "ryo.toml",
            &format!("{MANIFEST}\n[dependencies]\na = {{ path = \"a\" }}\n"),
        ),
        ("a/ryo.toml", &on("a", "b")),
        ("a/b/ryo.toml", &on("b", "c")),
        ("a/b/c/ryo.toml", &c),
        ("a/b/c/c.ryo", ""),
    ]);
    let entries = [
        locked(&files, "a", "a", "a"),
        locked(&files, "b", "a/b", "a/b"),
        locked(&files, "c", "a/b/c", "a/b/c"),
    ];
    files.write("ryo.lock", &format!("version = 1\n{}", entries.concat()));
    assert_eq!(codes(&files.path("")), BTreeMap::new());
    let mut client = with_folders(&[&files.uri("")]);
    expect(&mut client, &[]);
    // All at once, so that the first check that sees them knows of none.
    let last = files.uri("a/b/c/c.ryo");
    client.open(&last, 1, &wrong("width"));
    assert_eq!(version(&mut client, &last, 1), ["NAM0006 0:14-0:18"]);
    client.close(&last);
    client.shut_down();
}

#[test]
fn what_is_typed_can_name_other_dependencies_than_what_is_saved() {
    let on =
        |name: &str, path: &str| format!("\n[dependencies]\n{name} = {{ path = \"{path}\" }}\n");
    let named = |name: &str| UI.replace("\"ui\"", &format!("\"{name}\""));
    let files = Files::new(&[
        ("ryo.toml", MANIFEST),
        ("a/ryo.toml", &format!("{}{}", named("a"), on("b", "../b"))),
        ("b/ryo.toml", &named("b")),
        ("b/b.ryo", ""),
    ]);
    let mut client = with_folders(&[&files.uri("")]);
    let (typed, b) = (files.uri("a/ryo.toml"), files.uri("b/b.ryo"));
    client.open(&typed, 1, &named("a"));
    client.open(&b, 1, &wrong("width"));
    expect(&mut client, &[(&b, &["NAM0006 0:14-0:18"])]);
    version(&mut client, &typed, 1);
    // The next check knows of no dependency. By what is typed `a` is the only
    // one, and by what is saved it names another, whose text is not that of the
    // lock while it is taken from the editor.
    let entries = [locked(&files, "a", "a", "a"), locked(&files, "b", "b", "b")];
    files.write("ryo.lock", &format!("version = 1\n{}", entries.concat()));
    files.write("ryo.toml", &format!("{MANIFEST}{}", on("a", "a")));
    assert_eq!(codes(&files.path("")), BTreeMap::new());
    // This shows when it is over.
    files.write("main.ryo", &wrong("a"));
    let main = files.uri("main.ryo");
    client.watched(&[&files.uri("ryo.lock"), &files.uri("ryo.toml"), &main]);
    let expected: [(&str, &[&str]); 2] = [(&b, &["NAM0006 0:14-0:18"]), (&main, &[BOAT])];
    expect(&mut client, &expected);
    // Now what is saved counts for `a` itself too.
    client.close(&typed);
    assert_eq!(client.get("x", Value::Null), Err(-32601));
    expect(&mut client, &expected);
    client.shut_down();
}

#[test]
fn the_client_watches_the_directories_of_the_dependencies() {
    let files = Files::new(&[
        ("app/ryo.toml", &using("../ui")),
        ("app/main.ryo", ""),
        ("app/vendor/ui/ryo.toml", UI),
        ("ui/ryo.toml", UI),
    ]);
    let app = files.uri("app");
    let mut client = watching(&app, true);
    let mut wants = |manifest: &str, directories: &[&str]| {
        files.write("app/ryo.toml", manifest);
        client.watched(&[&files.uri("app/ryo.toml")]);
        let expected: BTreeSet<String> = directories.iter().map(|one| files.uri(one)).collect();
        client.until(&format!("{expected:?}"), |client| {
            (watched(client) == expected).then_some(())
        });
    };
    wants(&using("../ui"), &["ui"]);
    wants(&using("vendor/ui"), &["app/vendor/ui"]);
    wants(&using("../none"), &["none"]);
    // The directory around the package is no dependency, whatever is written,
    // and a path does not begin at the root of the disk.
    wants(&using("../.."), &[]);
    wants(&using("../ui"), &["ui"]);
    wants(&using("/vendor/ui"), &[]);
    wants(&using("../ui"), &["ui"]);
    // Nobody works on what was fetched.
    wants(&using(".ryo/deps/ui"), &[]);
    wants(&using("../ui"), &["ui"]);
    wants(MANIFEST, &[]);
    client.shut_down();
    // One that knows no such pattern is not asked.
    let mut client = watching(&app, false);
    expect_codes(&mut client, &files.path("app"));
    files.write("app/ryo.toml", &using("../ui"));
    client.watched(&[&files.uri("app/ryo.toml")]);
    expect_codes(&mut client, &files.path("app"));
    assert_eq!(client.count("client/registerCapability"), 1);
    client.shut_down();
}

#[cfg(unix)]
#[test]
fn behind_a_link_it_is_the_file_that_the_check_has_read() {
    let files = Files::new(&[
        ("src/app/ryo.toml", &using("../ui")),
        ("src/app/main.ryo", ""),
        ("src/ui/ryo.toml", UI),
        ("src/ui/ui.ryo", &wrong("width")),
        // What the texts of the paths alone would lead to.
        ("w/ui/ryo.toml", UI),
        ("w/ui/ui.ryo", ""),
    ]);
    std::os::unix::fs::symlink(files.path("src/app"), files.path("w/app")).unwrap();
    files.write("src/app/ryo.lock", &lock(&files, "src/ui", "../ui"));
    let real = uri(&files.path("src/ui/ui.ryo").canonicalize().unwrap());
    let mut client = with_folders(&[&files.uri("w/app")]);
    expect(&mut client, &[(&real, &["NAM0006 0:14-0:18"])]);
    files.write("src/ui/ui.ryo", "");
    client.watched(&[&real]);
    let manifest = files.uri("w/app/ryo.toml");
    expect(&mut client, &[(&manifest, &["DEP0017 6:0-6:2"])]);
    client.shut_down();
}

#[test]
fn behind_a_link_a_dependency_can_be_missing() {
    let files = Files::new(&[
        ("src/app/ryo.toml", &using("../ui")),
        ("src/app/main.ryo", ""),
        ("src/ui/ryo.toml", UI),
        ("w/x", ""),
    ]);
    std::os::unix::fs::symlink(files.path("src/app"), files.path("w/app")).unwrap();
    files.write("src/app/ryo.lock", &lock(&files, "src/ui", "../ui"));
    let ui = files.path("src").canonicalize().unwrap().join("ui");
    std::fs::remove_dir_all(&ui).unwrap();
    // An answer would ask for a check that sees it too.
    let mut client = start();
    client.polite = false;
    let mut client = watching_with(client, &files.uri("w/app"), true);
    let expected = BTreeSet::from([uri(&ui)]);
    client.until("where it has to be", |client| {
        (watched(client) == expected).then_some(())
    });
    let manifest = files.uri("w/app/ryo.toml");
    client.until("that it is missing", |client| {
        (!client.problems().get(&manifest)?.is_empty()).then_some(())
    });
    files.write("src/ui/ryo.toml", UI);
    client.watched(&[&uri(&ui)]);
    expect(&mut client, &[]);
    client.shut_down();
}

#[test]
fn what_a_dependency_beside_the_package_depends_on_counts_too() {
    let files = Files::new(&[
        ("app/ryo.toml", &using("../ui")),
        ("app/main.ryo", "fn main() {}\n"),
        (
            "ui/ryo.toml",
            &format!("{UI}\n[dependencies]\noak = {{ path = \"../far/oak\" }}\n"),
        ),
        ("ui/ui.ryo", "pub fn width() -> int { 1 }\n"),
        ("far/oak/ryo.toml", &UI.replace("ui", "oak")),
        ("far/oak/oak.ryo", "pub fn age() -> int { 1 }\n"),
    ]);
    let oak = locked(&files, "oak", "far/oak", "../far/oak");
    let ui = locked(&files, "ui", "ui", "../ui");
    files.write("app/ryo.lock", &format!("version = 1\n{oak}{ui}"));
    assert_eq!(checked(&files.path("app")), BTreeMap::new());
    let main = files.uri("app/main.ryo");
    let mut client = with_folders(&[&files.uri("app")]);
    client.open(&main, 1, "fn main() {}\n");
    assert_eq!(version(&mut client, &main, 1), [""; 0]);
    // Only `ui` names the package that changes.
    files.write("far/oak/oak.ryo", &wrong("age"));
    let found = checked(&files.path("app"));
    assert_eq!(found.len(), 1, "{found:?}");
    client.watched(&[&files.uri("far/oak/oak.ryo")]);
    client.until("the change far away", |client| {
        client.problems().keys().eq(found.keys()).then_some(())
    });
    client.shut_down();
}

#[test]
fn an_open_document_beside_the_package_follows_it() {
    // Two packages with one name, which only the application can see: `ui` has
    // the one, and the application the other.
    let oak = |path: &str| format!("oak = {{ path = \"{path}\" }}\n");
    let own = format!("{UI}\n[dependencies]\n{}", oak("../far/oak"));
    let oaks = UI.replace("ui", "oak");
    let files = Files::new(&[
        ("app/ryo.toml", &(using("../ui") + &oak("../near/oak"))),
        ("app/main.ryo", "fn main() {}\n"),
        ("ui/ryo.toml", &own),
        ("ui/ui.ryo", "pub fn width() -> int { 1 }\n"),
        ("far/oak/ryo.toml", &oaks),
        ("far/oak/oak.ryo", "pub fn age() -> int { 1 }\n"),
        ("near/oak/ryo.toml", &oaks),
        ("near/oak/oak.ryo", "pub fn age() -> int { 2 }\n"),
    ]);
    let put = |from: &str| {
        let oak = locked(&files, "oak", from, &format!("../{from}"));
        let ui = locked(&files, "ui", "ui", "../ui");
        files.write("app/ryo.lock", &format!("version = 1\n{oak}{ui}"));
    };
    put("near/oak");
    let manifest = files.uri("ui/ryo.toml");
    let found = checked(&files.path("app"));
    let found = found.get(&manifest).map(|(_, list)| list.as_slice());
    let Some([mistake]) = found else {
        panic!("one mistake in the other manifest: {found:?}");
    };
    let code = mistake.split(' ').next().unwrap();
    let told = |client: &Client| {
        let problems = client.problems();
        let mut list = problems.get(&manifest).into_iter().flatten();
        list.any(|one| one.starts_with(code))
    };
    let mut client = with_folders(&[&files.uri("app")]);
    client.open(&manifest, 1, &own);
    version(&mut client, &manifest, 1);
    client.until("the mistake", |client| told(client).then_some(()));
    // The application is mended, and nothing of `ui` changes.
    files.write("app/ryo.toml", &using("../ui"));
    put("far/oak");
    assert_eq!(checked(&files.path("app")), BTreeMap::new());
    client.watched(&[&files.uri("app/ryo.toml"), &files.uri("app/ryo.lock")]);
    client.until("no such mistake", |client| (!told(client)).then_some(()));
    client.shut_down();
}

#[test]
fn what_was_found_beside_a_package_goes_with_it() {
    let files = Files::new(&[
        ("app/ryo.toml", &using("../ui")),
        ("app/main.ryo", "fn main() {}\n"),
        ("ui/ryo.toml", UI),
        ("ui/ui.ryo", &wrong("width")),
    ]);
    files.write("app/ryo.lock", &lock(&files, "ui", "../ui"));
    let (main, ui) = (files.uri("app/main.ryo"), files.uri("ui/ui.ryo"));
    // No folder: the package is kept as long as the document is open.
    let mut client = with_folders(&[]);
    client.open(&main, 1, "fn main() {}\n");
    let mistake: [(&str, &[&str]); 1] = [(&ui, &["NAM0006 0:14-0:18"])];
    expect(&mut client, &mistake);
    // Mended on the disk. Nobody has the file open, so no other package tells.
    let put = |client: &mut Client, text: &str| {
        files.write("ui/ui.ryo", text);
        files.write("app/ryo.lock", &lock(&files, "ui", "../ui"));
        client.watched(&[&ui, &files.uri("app/ryo.lock")]);
    };
    put(&mut client, "pub fn width() -> int { 1 }\n");
    expect(&mut client, &[]);
    put(&mut client, &wrong("width"));
    expect(&mut client, &mistake);
    client.close(&main);
    expect(&mut client, &[]);
    client.shut_down();
}

#[test]
fn a_text_counts_before_it_is_on_the_disk() {
    let files = Files::new(&[("ryo.toml", MANIFEST), ("a.ryo", "fn a() { b() }\n")]);
    let mut client = with_folders(&[&files.uri("")]);
    let (a, b) = (files.uri("a.ryo"), files.uri("sub/../b.ryo"));
    expect(&mut client, &[(&a, &["NAM0006 0:9-0:10"])]);
    client.open(&b, 1, "fn b() {}\n");
    assert_eq!(version(&mut client, &b, 1), [""; 0]);
    expect(&mut client, &[]);
    // Published under the name that the editor gave it.
    assert!(!client.published.contains_key(&files.uri("b.ryo")));
    client.change(&b, 2, "fn b() { c() }\n");
    assert_eq!(version(&mut client, &b, 2), ["NAM0006 0:9-0:10"]);
    // Closed, it is not there any more, for the disk does not have it.
    client.close(&b);
    expect(&mut client, &[(&a, &["NAM0006 0:9-0:10"])]);
    client.shut_down();
}

#[test]
fn a_file_is_published_under_one_uri() {
    let files = Files::new(&[("ryo.toml", MANIFEST), ("a b.ryo", &wrong("a"))]);
    let mut client = with_folders(&[&files.uri("")]);
    let made = files.uri("a b.ryo");
    assert!(made.ends_with("/a%20b.ryo"), "{made}");
    let list = [BOAT];
    expect(&mut client, &[(&made, &list)]);
    // Opened under two others, one after the other.
    let first = made.replace("/a%20b", "/x/../%61%20b");
    let second = made.replace("file://", "file://localhost");
    client.open(&first, 1, &wrong("a"));
    expect(&mut client, &[(&first, &list)]);
    client.open(&second, 2, &wrong("a"));
    expect(&mut client, &[(&second, &list)]);
    // A change under any of its names is one of the document.
    client.change(&made, 3, &wrong("aa"));
    assert_eq!(version(&mut client, &second, 3), ["NAM0006 0:11-0:15"]);
    // Closed with the text that the disk has: only the name of the list changes.
    client.change(&made, 4, &wrong("a"));
    assert_eq!(version(&mut client, &second, 4), list);
    client.close(&first);
    expect(&mut client, &[(&made, &list)]);
    // No list was ever under two of them.
    let mut published: BTreeMap<String, bool> = BTreeMap::new();
    for one in &client.all {
        if one.message["method"] == "textDocument/publishDiagnostics" {
            let params = &one.message["params"];
            let uri = params["uri"].as_str().unwrap().to_owned();
            let some = !params["diagnostics"].as_array().unwrap().is_empty();
            published.insert(uri, some);
            let lists = published.values().filter(|&&some| some).count();
            assert!(lists <= 1, "{}", client.transcript());
        }
    }
    client.shut_down();
}

#[test]
fn an_open_document_is_published_after_every_check_and_another_file_when_it_changes() {
    let files = Files::new(&[
        ("ryo.toml", MANIFEST),
        ("a.ryo", &wrong("a")),
        ("b.ryo", &wrong("b")),
        ("c.ryo", "fn c() {}\n"),
    ]);
    let mut client = with_folders(&[&files.uri("")]);
    let [a, b, c] = ["a.ryo", "b.ryo", "c.ryo"].map(|name| files.uri(name));
    let one: &[&str] = &[BOAT];
    expect(&mut client, &[(&a, one), (&b, one)]);
    client.open(&c, 1, "fn c() {}\n");
    version(&mut client, &c, 1);
    for number in 2..5 {
        client.change(&c, number, "fn c() {}\n");
        version(&mut client, &c, number);
    }
    assert_eq!(client.lists(&c).len(), 4);
    assert_eq!((client.lists(&a).len(), client.lists(&b).len()), (1, 1));
    // An empty list is sent once.
    files.write("a.ryo", "fn a() {}\n");
    client.watched(&[&a]);
    expect(&mut client, &[(&b, one)]);
    client.change(&c, 9, "fn c() {}\n");
    version(&mut client, &c, 9);
    assert_eq!(client.lists(&a).len(), 2);
    // Files that nobody has open come first.
    client.change(&c, 10, "fn boat() {}\ntype Boat {}\n");
    expect(&mut client, &[]);
    version(&mut client, &c, 10);
    let last = client.all.iter().rev().take(2);
    let last: Vec<&Value> = last.map(|one| &one.message["params"]["uri"]).collect();
    assert_eq!(last, [&c, &b]);
    client.shut_down();
}

#[test]
fn a_closed_document_counts_as_it_is_on_the_disk() {
    let files = Files::new(&[("ryo.toml", MANIFEST), ("a.ryo", &wrong("a"))]);
    let mut client = with_folders(&[&files.uri("")]);
    let a = files.uri("a.ryo");
    expect(&mut client, &[(&a, &[BOAT])]);
    client.open(&a, 1, "fn a() {}\n");
    expect(&mut client, &[]);
    client.close(&a);
    expect(&mut client, &[(&a, &[BOAT])]);
    assert_eq!(client.published[&a].version, None);
    client.shut_down();
}

#[test]
fn a_file_belongs_to_the_nearest_package() {
    let files = Files::new(&[
        ("far/ryo.toml", MANIFEST),
        ("far/off/b.ryo", "fn b() { a() }\n"),
        ("far/a.ryo", &wrong("a")),
        ("other/c.ryo", &wrong("c")),
    ]);
    let mut client = with_folders(&[]);
    let (a, b) = (files.uri("far/a.ryo"), files.uri("far/off/b.ryo"));
    // The package is checked whole, though only one file is open.
    client.open(&b, 1, "fn b() { a() }\n");
    expect(&mut client, &[(&a, &[BOAT]), (&b, &["NAM0003 0:9-0:10"])]);
    client.shut_down();
}

#[test]
fn a_file_without_a_package_belongs_to_its_folder_or_its_directory() {
    let files = Files::new(&[("w/deep/down/a.ryo", ""), ("lone/b.ryo", "")]);
    // Of two folders the inner one.
    let mut client = with_folders(&[&files.uri("w"), &files.uri("w/deep")]);
    let (a, b) = (files.uri("w/deep/down/a.ryo"), files.uri("lone/b.ryo"));
    client.open(&a, 1, &wrong("a"));
    let missing = files.uri("w/deep/ryo.toml");
    let no_package: &[&str] = &["CFG0009 0:0-0:0"];
    expect(&mut client, &[(&missing, no_package)]);
    client.open(&b, 1, &wrong("b"));
    expect(
        &mut client,
        &[
            (&missing, no_package),
            (&files.uri("lone/ryo.toml"), no_package),
        ],
    );
    // Both are gone with their documents.
    client.close(&a);
    client.close(&b);
    expect(&mut client, &[]);
    client.shut_down();
}

#[test]
fn a_folder_is_looked_up_from_itself_upwards() {
    let files = Files::new(&[
        ("w/ryo.toml", MANIFEST),
        ("w/a.ryo", &wrong("a")),
        ("w/isle/b.ryo", ""),
        ("empty/deep/ryo.toml", MANIFEST),
        ("empty/deep/c.ryo", &wrong("c")),
    ]);
    // A package further down is not looked for, and a folder without one has
    // none.
    let mut client = with_folders(&[&files.uri("empty"), &files.uri("w/isle"), "untitled:x"]);
    let (a, c) = (files.uri("w/a.ryo"), files.uri("empty/deep/c.ryo"));
    expect(&mut client, &[(&a, &[BOAT])]);
    assert_eq!(client.count("textDocument/publishDiagnostics"), 1);
    // It is found when a file of it is opened.
    client.open(&c, 1, &wrong("c"));
    expect(&mut client, &[(&a, &[BOAT]), (&c, &[BOAT])]);
    client.close(&c);
    expect(&mut client, &[(&a, &[BOAT])]);
    client.shut_down();
}

#[test]
fn the_folders_count_from_initialized_on() {
    let files = Files::new(&[
        ("ryo.toml", MANIFEST),
        ("a.ryo", &wrong("a")),
        ("x/b.ryo", ""),
    ]);
    let mut client = start();
    let root = files.uri("");
    client
        .get(
            "initialize",
            json!({"capabilities": {}, "rootUri": root, "workspaceFolders": null}),
        )
        .unwrap();
    // Asked for as the package of the document, and gone with it.
    let (a, b) = (files.uri("a.ryo"), files.uri("x/b.ryo"));
    client.open(&b, 1, "");
    expect(&mut client, &[(&a, &[BOAT])]);
    client.close(&b);
    expect(&mut client, &[]);
    client.notify("initialized", json!({}));
    expect(&mut client, &[(&a, &[BOAT])]);
    client.shut_down();
}

#[test]
fn initialized_asks_for_a_check_of_what_is_kept_already() {
    let files = Files::new(&[("ryo.toml", MANIFEST), ("a.ryo", "")]);
    let mut client = start();
    let root = files.uri("");
    client
        .get("initialize", json!({"capabilities": {}, "rootUri": root}))
        .unwrap();
    let (a, b) = (files.uri("a.ryo"), files.uri("b.ryo"));
    client.open(&a, 1, "");
    version(&mut client, &a, 1);
    // Nobody says a word of this one.
    files.write("b.ryo", &wrong("b"));
    client.notify("initialized", json!({}));
    expect(&mut client, &[(&b, &[BOAT])]);
    client.shut_down();
}

#[test]
fn what_is_only_called_like_the_manifest_makes_no_package() {
    let files = Files::new(&[
        ("ryo.toml", MANIFEST),
        ("isle/ryo.toml/x", ""),
        ("isle/b.ryo", ""),
    ]);
    let mut client = with_folders(&[]);
    client.open(&files.uri("isle/old-ryo.toml"), 1, MANIFEST);
    let b = files.uri("isle/b.ryo");
    client.open(&b, 1, &wrong("b"));
    // Were `isle` one, its check would fail, and the version would be missing.
    assert_eq!(version(&mut client, &b, 1), [BOAT]);
    assert_eq!(client.count("window/showMessage"), 0);
    client.shut_down();
}

#[test]
fn a_file_in_directories_that_are_not_there_yet_is_in_the_package_above() {
    let files = Files::new(&[("isle/ryo.toml", MANIFEST), ("isle/a.ryo", "fn a() {}\n")]);
    let mut client = with_folders(&[]);
    let c = files.uri("isle/docks/north/c.ryo");
    client.open(&c, 1, &wrong("c"));
    // Alone in a package of its own it would have no `ryo.toml`.
    assert_eq!(version(&mut client, &c, 1), [BOAT]);
    assert_eq!(client.problems().len(), 1);
    // The nearest is what counts, also if nobody has written it.
    let manifest = files.uri("isle/docks/ryo.toml");
    client.open(&manifest, 1, "[package]\n");
    client.until("what is missing in it", |client| {
        client.problems().contains_key(&manifest).then_some(())
    });
    client.shut_down();
}

/// A package with another one inside it.
fn nested() -> Files {
    Files::new(&[
        ("ryo.toml", MANIFEST),
        ("a.ryo", "fn a() {}\n"),
        ("isle/ryo.toml", MANIFEST),
        ("isle/b.ryo", "fn b() {}\n"),
    ])
}

#[test]
fn a_change_in_the_inner_package_is_one_in_the_outer_too() {
    let files = nested();
    let mut client = with_folders(&[&files.uri("")]);
    let (a, b) = (files.uri("a.ryo"), files.uri("isle/b.ryo"));
    client.open(&a, 1, "use isle.{b}\nfn a() { b() }\n");
    assert_eq!(version(&mut client, &a, 1), ["NAM0009 0:10-0:11"]);
    // Only the outer package can say something of `a.ryo`.
    client.open(&b, 1, "pub fn b() -> void {}\n");
    expect(&mut client, &[]);
    client.change(&b, 2, "pub fn c() -> void {}\n");
    client.until("an error in the outer package", |client| {
        (!client.published[&a].list.is_empty()).then_some(())
    });
    client.shut_down();
}

#[test]
fn what_several_packages_say_is_said_once_and_sorted() {
    let files = nested();
    let mut client = with_folders(&[&files.uri("")]);
    let b = files.uri("isle/b.ryo");
    // The outer package knows a module `isle`, and the inner one does not.
    let text = "use isle.{b}\nfn b() -> Boat { c }\n";
    client.open(&b, 1, text);
    let list = version(&mut client, &b, 1);
    let of = |directory: &str| -> Vec<(String, u32)> {
        let layer = ryo_driver::check::DiskLayer::new(files.path(directory));
        let checked = ryo_driver::check(&layer).unwrap();
        let all = checked.diagnostics.iter();
        all.map(|one| (one.code().id().to_owned(), one.span().range.start()))
            .collect()
    };
    files.write("isle/b.ryo", text);
    let mut expected = of("isle");
    for one in of("") {
        if !expected.contains(&one) {
            expected.push(one);
        }
    }
    expected.sort_by_key(|(code, start)| (*start, code.clone()));
    let codes: Vec<&str> = list
        .iter()
        .map(|one| one.split_once(' ').unwrap().0)
        .collect();
    let expected: Vec<&str> = expected.iter().map(|(code, _)| &**code).collect();
    assert_eq!(codes, expected);
    assert!(
        of("").len() + of("isle").len() > codes.len(),
        "both say some of it"
    );
    assert_ne!(of(""), of("isle"), "and one says more");
    client.shut_down();
}

#[test]
fn a_document_has_a_version_when_all_its_packages_were_given_it() {
    let files = nested();
    let mut client = with_folders(&[&files.uri("")]);
    let (a, b) = (files.uri("a.ryo"), files.uri("isle/b.ryo"));
    // The first check of the folder can be running when a document is opened,
    // and would give one more list. After this none is left.
    client.open(&a, 1, "fn a() {}\n");
    version(&mut client, &a, 1);
    client.open(&b, 5, &wrong("b"));
    version(&mut client, &b, 5);
    let versions = |client: &Client| -> Vec<Option<i64>> {
        client.lists(&b).iter().map(|one| one.version).collect()
    };
    // Two packages: after the check of the first the second is still to come.
    assert_eq!(
        versions(&client),
        [None, Some(5)],
        "{}",
        client.transcript()
    );
    client.change(&b, 6, &wrong("b"));
    version(&mut client, &b, 6);
    // The lowest of both.
    assert_eq!(versions(&client)[2..], [Some(5), Some(6)]);
    // Opened again, it counts from the beginning, and no check has seen that.
    client.open(&b, 6, "fn b() {}\n");
    client.until("two more", |client| {
        (versions(client).len() == 6).then_some(())
    });
    assert_eq!(versions(&client)[4..], [None, Some(6)]);
    client.shut_down();
}

#[test]
fn a_manifest_can_come_and_go() {
    let files = Files::new(&[("ryo.toml", MANIFEST), ("isle/b.ryo", "")]);
    let mut client = with_folders(&[&files.uri("")]);
    let (b, manifest) = (files.uri("isle/b.ryo"), files.uri("isle/ryo.toml"));
    client.open(&b, 1, "use isle.{c}\n");
    let outer = version(&mut client, &b, 1);
    // In the editor alone.
    client.open(&manifest, 1, "[package]\n");
    version(&mut client, &manifest, 1);
    client.until("the inner package", |client| {
        (client.published[&manifest].list.len() > 1).then_some(())
    });
    client.close(&manifest);
    expect(
        &mut client,
        &[(&b, &outer.iter().map(|one| &**one).collect::<Vec<_>>())],
    );
    // On the disk.
    files.write("isle/ryo.toml", "[package]\n");
    client.watched(&[&manifest]);
    client.until("the inner package", |client| {
        (client.published[&manifest].list.len() > 1).then_some(())
    });
    files.remove("isle/ryo.toml");
    client.watched(&[&manifest]);
    expect(
        &mut client,
        &[(&b, &outer.iter().map(|one| &**one).collect::<Vec<_>>())],
    );
    client.shut_down();
}

#[test]
fn a_package_that_takes_the_place_of_another_is_checked() {
    let files = Files::new(&[("isle/ryo.toml", MANIFEST), ("isle/docks/c.ryo", "")]);
    let mut client = with_folders(&[]);
    let c = files.uri("isle/docks/c.ryo");
    client.open(&c, 1, &wrong("c"));
    expect(&mut client, &[(&c, &[BOAT])]);
    // Without a package the document belongs to its own directory. What went
    // away was above that, so nothing has happened to a file in it.
    files.remove("isle/ryo.toml");
    client.watched(&[&files.uri("isle/ryo.toml")]);
    let missing = files.uri("isle/docks/ryo.toml");
    expect(&mut client, &[(&missing, &["CFG0009 0:0-0:0"])]);
    client.shut_down();
}

#[test]
fn a_document_where_there_are_no_modules_has_an_empty_list() {
    let files = Files::new(&[("ryo.toml", MANIFEST), ("a.ryo", "fn a() {}\n")]);
    let mut client = with_folders(&[&files.uri("")]);
    let hidden = files.uri(".old/b.ryo");
    client.open(&hidden, 1, &wrong("b"));
    assert_eq!(version(&mut client, &hidden, 1), [""; 0]);
    client.shut_down();
}

#[test]
fn a_file_that_is_saved_or_was_changed_elsewhere_is_read_again() {
    let files = Files::new(&[
        ("ryo.toml", MANIFEST),
        ("a.ryo", "fn a() {}\n"),
        ("b.ryo", "fn b() {}\n"),
    ]);
    let mut client = with_folders(&[&files.uri("")]);
    let (a, b) = (files.uri("a.ryo"), files.uri("b.ryo"));
    client.open(&b, 1, "fn b() {}\n");
    version(&mut client, &b, 1);
    let before = client.lists(&b).len();
    files.write("a.ryo", &wrong("a"));
    client.watched(&["untitled:x", &a]);
    expect(&mut client, &[(&a, &[BOAT])]);
    files.write("a.ryo", "fn a() {}\n");
    client.save(&b);
    expect(&mut client, &[]);
    // What is open is taken from the editor, whatever the disk has.
    files.write("b.ryo", &wrong("b"));
    client.watched(&[&b]);
    // After one for the first `a.ryo` and one for the second.
    client.until("another check", |client| {
        (client.lists(&b).len() == before + 3).then_some(())
    });
    assert!(client.problems().is_empty());
    client.shut_down();
}

#[test]
fn positions_are_those_of_the_text_that_the_client_has() {
    // A lone CR is an error, and ends a line for the client. A mark at the
    // beginning is a character of the client's text.
    let text = "\u{feff}let a = \"é𝄞\" + low\r";
    for (encoding, shut, open) in [
        ("utf-16", "0:19-1:0", "0:20-1:0"),
        ("utf-8", "0:22-1:0", "0:25-1:0"),
    ] {
        let files = Files::new(&[("ryo.toml", MANIFEST), ("a.ryo", text)]);
        let a = files.uri("a.ryo");
        let mut client = start();
        let general = json!({"positionEncodings": [encoding]});
        client.initialize(json!({
            "capabilities": {"general": general},
            "rootUri": files.uri(""),
        }));
        expect(&mut client, &[(&a, &[&format!("LEX0001 {shut}")])]);
        client.open(&a, 1, text);
        assert_eq!(version(&mut client, &a, 1), [format!("LEX0001 {open}")]);
        // Without the mark, and behind an end of each kind.
        client.change(&a, 2, &format!("//\r//\r\n//\n{}", &text[3..]));
        let last = shut.replace("0:", "3:").replace("1:", "4:");
        let expected = ["LEX0001 0:2-1:2".to_owned(), format!("LEX0001 {last}")];
        assert_eq!(version(&mut client, &a, 2), expected);
        client.shut_down();
    }
}

#[test]
fn a_package_that_cannot_be_checked_says_so_once() {
    // A directory of that name is no file, and so no package. It is one to the
    // check of the folder that a document falls back to.
    let files = Files::new(&[
        ("w/ryo.toml/x", ""),
        ("w/a.ryo", ""),
        ("x/ryo.toml", MANIFEST),
    ]);
    let folder = files.uri("w");
    let mut client = with_folders(&[&folder]);
    let (a, x) = (files.uri("w/a.ryo"), files.uri("x/x.ryo"));
    let shown = |client: &Client| client.count("window/showMessage");
    client.open(&a, 1, &wrong("a"));
    client.until("a message", |client| (shown(client) == 1).then_some(()));
    let message = &client.all.last().unwrap().message;
    assert_eq!(message["params"]["type"], 1);
    // The next check says the same, so nobody hears of it. It is over when that
    // of another package is, which was asked for later.
    client.change(&a, 2, &wrong("a"));
    client.open(&x, 1, "");
    version(&mut client, &x, 1);
    assert_eq!(shown(&client), 1);
    // When the reason goes away the package is checked again.
    files.remove("w/ryo.toml/x");
    std::fs::remove_dir(files.path("w/ryo.toml")).unwrap();
    files.write("w/ryo.toml", MANIFEST);
    client.watched(&[&a]);
    assert_eq!(version(&mut client, &a, 2), [BOAT]);
    assert_eq!(shown(&client), 1);
    client.shut_down();
}

#[test]
fn what_is_not_checked_is_said_once_for_each_package() {
    let files = nested();
    let mut client = with_folders(&[&files.uri("")]);
    let b = files.uri("isle/b.ryo");
    // Any number is a version.
    for number in -1..2 {
        client.open(&b, number, "fn b() {}\n");
        version(&mut client, &b, number);
    }
    let said: Vec<&Value> = client
        .all
        .iter()
        .map(|one| &one.message)
        .filter(|one| one["method"] == "window/logMessage")
        .collect();
    assert_eq!(said.len(), 2, "{}", client.transcript());
    for one in &said {
        assert_eq!(one["params"]["type"], 3);
    }
    assert_ne!(said[0], said[1]);
    client.shut_down();
}

#[test]
fn a_dependency_that_was_not_read_is_named() {
    let manifest = format!("{MANIFEST}\n[dependencies]\nui = {{ path = \"../ui\" }}\n");
    let files = Files::new(&[("ryo.toml", &manifest), ("a.ryo", &wrong("a"))]);
    let mut client = with_folders(&[&files.uri("")]);
    expect(
        &mut client,
        &[
            (&files.uri("a.ryo"), &[BOAT]),
            (&files.uri("ryo.toml"), &["DEP0009 6:0-6:2"]),
        ],
    );
    let is_it = |one: &&client::Received| one.message["method"] == "window/logMessage";
    let said = client.all.iter().find(is_it).unwrap();
    let text = said.message["params"]["message"].as_str().unwrap();
    assert!(text.contains("`ui`"), "{text}");
    client.shut_down();
}

#[test]
fn a_related_place_in_an_open_document_has_its_uri() {
    let files = Files::new(&[
        ("ryo.toml", MANIFEST),
        ("a.ryo", "private let hold = 1\n"),
        ("b.ryo", "fn b() -> int { hold }\n"),
    ]);
    let mut client = start();
    let related = json!({"publishDiagnostics": {"relatedInformation": true}});
    let root = files.uri("");
    client.initialize(json!({"capabilities": {"textDocument": related}, "rootUri": root}));
    let b = files.uri("b.ryo");
    let place = |client: &Client| {
        let list = &client.published.get(&b)?.list;
        let uri = &list.first()?["relatedInformation"][0]["location"]["uri"];
        Some(uri.as_str()?.to_owned())
    };
    let made = files.uri("a.ryo");
    assert_eq!(client.until("an error", place), made);
    let from = |client: &Client| {
        let list = &client.published.get(&b)?.list;
        let range = &list.first()?["relatedInformation"][0]["location"]["range"];
        range["start"]["character"].as_u64()
    };
    let start = from(&client).unwrap();
    let other = files.uri("./a.ryo");
    client.open(&other, 1, "private let hold = 1\n");
    client.until("the name of the document", |client| {
        (place(client)? == other).then_some(())
    });
    assert_eq!(from(&client), Some(start));
    // The place is in the text that the editor has, with the mark.
    client.change(&other, 2, "\u{feff}private let hold = 1\n");
    client.until("one character more", |client| {
        (from(client)? == start + 1).then_some(())
    });
    client.close(&made);
    client.until("the name of the file", |client| {
        (place(client)? == made).then_some(())
    });
    client.shut_down();
}

#[test]
fn a_related_place_in_a_dependency_has_the_uri_of_the_document_too() {
    let hold = "private let hold = 1\n";
    let files = Files::new(&[
        ("app/ryo.toml", &using("../ui")),
        ("app/b.ryo", "use ui.{hold}\n"),
        ("ui/ryo.toml", UI),
        ("ui/a.ryo", hold),
    ]);
    files.write("app/ryo.lock", &lock(&files, "ui", "../ui"));
    let mut client = start();
    let related = json!({"publishDiagnostics": {"relatedInformation": true}});
    let root = files.uri("app");
    client.initialize(json!({"capabilities": {"textDocument": related}, "rootUri": root}));
    let (b, made) = (files.uri("app/b.ryo"), files.uri("ui/a.ryo"));
    let place = |client: &Client| {
        let list = &client.published.get(&b)?.list;
        let place = &list.first()?["relatedInformation"][0]["location"];
        let start = place["range"]["start"]["character"].as_u64()?;
        Some((place["uri"].as_str()?.to_owned(), start))
    };
    let is = |client: &mut Client, uri: &str, start: u64| {
        let what = format!("{start} in {uri}");
        client.until(&what, |client| {
            (place(client)? == (uri.to_owned(), start)).then_some(())
        });
    };
    let (_, start) = client.until("an error", place);
    is(&mut client, &made, start);
    let lists = |client: &Client| client.lists(&b).len();
    let count = lists(&client);

    // The file has not changed, so the application is not checked again.
    let other = files.uri("ui/./a.ryo");
    client.open(&other, 1, hold);
    is(&mut client, &other, start);
    client.change(&other, 2, &format!("\u{feff}{hold}"));
    is(&mut client, &other, start + 1);
    // What is typed there does not change what a place is called.
    client.change(&other, 3, "\u{feff}fn a() {}\n");
    assert_eq!(version(&mut client, &other, 3), [""; 0]);
    client.close(&other);
    is(&mut client, &made, start);
    assert_eq!(lists(&client), count + 3);

    // The list of an open document says which text it is about.
    client.open(&b, 7, "use ui.{hold}\n");
    assert_eq!(version(&mut client, &b, 7).len(), 1);
    client.open(&other, 8, hold);
    is(&mut client, &other, start);
    assert_eq!(client.published[&b].version, Some(7));
    client.shut_down();
}

#[test]
fn a_package_can_be_open_before_its_directory_is_there() {
    let files = Files::new(&[]);
    let mut client = with_folders(&[]);
    let (a, manifest) = (files.uri("new/a.ryo"), files.uri("new/ryo.toml"));
    client.open(&manifest, 1, MANIFEST);
    client.open(&a, 1, &wrong("a"));
    assert_eq!(version(&mut client, &a, 1), [BOAT]);
    assert_eq!(version(&mut client, &manifest, 1), [""; 0]);
    assert_eq!(client.count("window/showMessage"), 0);
    client.shut_down();
}
