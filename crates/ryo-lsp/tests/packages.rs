//! The diagnostics of packages: which are kept, when each is checked, and what
//! is published of it. Each test drives a server through its streams.

mod client;

use client::{Client, Files, Published, entry, uri};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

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

#[test]
fn every_package_of_the_suite_is_published_as_it_is_checked() {
    let suite = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/29-tools/check");
    let mut packages = Vec::new();
    let mut directories = vec![suite.canonicalize().unwrap()];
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
    assert!(packages.len() > 20, "{}", packages.len());
    for package in packages {
        let layer = ryo_driver::check::DiskLayer::new(&package);
        let checked = ryo_driver::check(&layer).unwrap();
        let mut expected: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for diagnostic in &checked.diagnostics {
            let name = checked.sources.file(diagnostic.span().file).name();
            let list = expected.entry(uri(&package.join(name))).or_default();
            list.push(diagnostic.code().id().to_owned());
        }
        // Something is open, for a folder without a `ryo.toml` is no package.
        let mut client = with_folders(&[&uri(&package)]);
        let open = uri(&package.join("a/b/none.txt"));
        client.open(&open, 1, "");
        version(&mut client, &open, 1);
        let codes = |one: &Published| {
            let codes = one
                .list
                .iter()
                .map(|one| one["code"].as_str().unwrap().to_owned());
            codes.collect::<Vec<String>>()
        };
        let found = client
            .published
            .iter()
            .filter(|(_, one)| !one.list.is_empty());
        let found: BTreeMap<String, Vec<String>> =
            found.map(|(uri, one)| (uri.clone(), codes(one))).collect();
        assert_eq!(found, expected, "{}", package.display());
        client.shut_down();
    }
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
    client.open(&b, 1, "pub fn b() {}\n");
    expect(&mut client, &[]);
    client.change(&b, 2, "pub fn c() {}\n");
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
    expect(&mut client, &[(&files.uri("a.ryo"), &[BOAT])]);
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
    let other = files.uri("./a.ryo");
    client.open(&other, 1, "private let hold = 1\n");
    client.until("the name of the document", |client| {
        (place(client)? == other).then_some(())
    });
    client.close(&made);
    client.until("the name of the file", |client| {
        (place(client)? == made).then_some(())
    });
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
