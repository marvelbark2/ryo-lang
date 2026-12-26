//! Random work in an editor, against a model.
//!
//! A small package with a second one inside it, and a directory beside both.
//! At times the package depends on one of the two, and the second one on the
//! directory. Files are opened, changed, closed, written and removed, `ryo.toml`
//! too, under URIs that are spelled in two ways, some of it faster than anything
//! can be checked, and `ryo.lock` is made anew. When the editor waits, what is
//! published has to be what [`ryo_driver::check::check_at`] says of the packages
//! that are kept, when it reads them from a directory that holds the same texts:
//! those of the editor for the package, and those of the disk for what it depends
//! on.
//!
//! The model is written apart from the server: it knows the packages from lists
//! of names, counts columns character by character, and builds the directory
//! anew for each package.

mod client;

use client::{Client, Files, uri};
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use ryo_base::FileId;
use ryo_driver::check::{DiskLayer, check_at};
use ryo_driver::deps::contents_hash;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

/// The files, from the directory that has them all. The workspace folder is
/// `w`.
const NAMES: [&str; 9] = [
    "w/ryo.toml",
    "w/a.ryo",
    "w/docks/b.ryo",
    "w/isle/ryo.toml",
    "w/isle/a.ryo",
    "w/isle/docks/c.ryo",
    "w/.old/d.ryo",
    "beside/ryo.toml",
    "beside/a b.ryo",
];

/// Files that are no source, one below each directory that can be a package.
const LAST: [&str; 4] = [
    "beside/end.txt",
    "w/.old/end.txt",
    "w/docks/end.txt",
    "w/isle/docks/end.txt",
];

const LIBRARY: &str = "[package]\nname = \"harbour\"\nedition = \"1\"\nkind = \"lib\"\n";

/// Those of the package, with a dependency beside it and one inside.
const ON_BESIDE: &str = "[package]\nname = \"harbour\"\nedition = \"1\"\nkind = \"lib\"\n\n[dependencies]\nui = { path = \"../beside\" }\n";
const ON_ISLE: &str = "[package]\nname = \"harbour\"\nedition = \"1\"\nkind = \"lib\"\n\n[dependencies]\nisle = { path = \"isle\" }\n";

/// Those of the one inside it.
const ISLE: &str = "[package]\nname = \"isle\"\nedition = \"1\"\nkind = \"lib\"\n";
const ISLE_ON_BESIDE: &str = "[package]\nname = \"isle\"\nedition = \"1\"\nkind = \"lib\"\n\n[dependencies]\nui = { path = \"../../beside\" }\n";

/// That of the directory beside both.
const UI: &str = "[package]\nname = \"ui\"\nedition = \"1\"\nkind = \"lib\"\n";

/// What `ryo.lock` has for each `ryo.toml` with a dependency: its name, its
/// directory, and the path in `ryo.toml`.
const LOCKS: [(&str, &str, &str, &str); 3] = [
    (ON_BESIDE, "ui", "beside", "../beside"),
    (ON_ISLE, "isle", "w/isle", "isle"),
    (ISLE_ON_BESIDE, "ui", "beside", "../../beside"),
];

/// How often no dependency, one, or two were loaded in what the model expects.
static LOADED: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];

/// The first is right, and there most of the time.
const MANIFESTS: [&str; 8] = [
    LIBRARY,
    LIBRARY,
    ON_BESIDE,
    ON_BESIDE,
    ON_ISLE,
    "[package]\nname = 1\r\nedition = \"é\"\n",
    "[package\n",
    "",
];

const SOURCES: [&str; 14] = [
    "",
    "fn a() {}\n",
    "pub fn a() { b() }\n",
    "fn b(n: int) -> Boat {\n  let n = 1\n  c\n}\n",
    "use docks.{b, c}\nfn d() { b() }\n",
    "use isle.{a}\r\nuse isle.docks.{c}\r\nfn e() { a(c) }\r\n",
    "\u{feff}let c = \"é𝄞\" + low + \"𝄞\" + low\n",
    "\u{feff}type Boat {\n  name: str // é\n}\n",
    "// é\rlet max = 40\r",
    "private let c = 1\nlet max = c\n",
    "pub type Boat {\n  name: str\n}\nfn Boat() {}\n",
    "fn a( {\n",
    "let a = \"never ends\nlet b = \"é𝄞\n",
    "fn \u{0}() {}\n",
];

/// A step of the editor, or of somebody else on the disk. Files and texts are
/// chosen by numbers.
#[derive(Debug, Clone)]
enum Step {
    /// The flag says how the URI is spelled.
    Open(usize, usize, bool),
    Change(usize, usize, bool),
    Close(usize, bool),
    Write(usize, usize),
    Remove(usize),
    /// Somebody runs `ryo deps`, in the package or in the one inside.
    Lock(bool),
}

/// How a run begins, and what happens then.
#[derive(Debug, Clone)]
struct Run {
    disk: Vec<Option<usize>>,
    utf_8: bool,
    /// Whether the editor has the folder open.
    folder: bool,
    /// With each, whether the editor waits after it.
    steps: Vec<(Step, bool)>,
}

fn run() -> impl Strategy<Value = Run> {
    let file = || 0..NAMES.len();
    let text = || 0..SOURCES.len() * MANIFESTS.len();
    let step = prop_oneof![
        4 => (file(), text(), any::<bool>()).prop_map(|(a, b, c)| Step::Open(a, b, c)),
        4 => (file(), text(), any::<bool>()).prop_map(|(a, b, c)| Step::Change(a, b, c)),
        3 => (file(), any::<bool>()).prop_map(|(a, b)| Step::Close(a, b)),
        2 => (file(), text()).prop_map(|(a, b)| Step::Write(a, b)),
        2 => file().prop_map(Step::Remove),
        4 => any::<bool>().prop_map(Step::Lock),
    ];
    let disk = proptest::collection::vec(proptest::option::of(text()), NAMES.len());
    let steps = proptest::collection::vec((step, proptest::bool::weighted(0.6)), 1..20);
    let chance = proptest::bool::weighted;
    (disk, any::<bool>(), chance(0.8), steps, chance(0.2)).prop_map(
        |(mut disk, utf_8, folder, mut steps, chain)| {
            if chain {
                // One dependency has another one, and the lock is right. That is
                // too much to come about by itself.
                for (name, one) in [
                    ("w/ryo.toml", ON_ISLE),
                    ("w/isle/ryo.toml", ON_BESIDE),
                    ("beside/ryo.toml", LIBRARY),
                ] {
                    let file = NAMES.iter().position(|one| *one == name).unwrap();
                    disk[file] = MANIFESTS.iter().position(|other| *other == one);
                }
                steps.insert(0, (Step::Lock(false), true));
            }
            Run {
                disk,
                utf_8,
                folder,
                steps,
            }
        },
    )
}

fn text(file: usize, text: usize) -> &'static str {
    if !NAMES[file].ends_with(".toml") {
        return SOURCES[text % SOURCES.len()];
    }
    match (NAMES[file], MANIFESTS[text % MANIFESTS.len()]) {
        ("w/isle/ryo.toml", LIBRARY | ON_ISLE) => ISLE,
        ("w/isle/ryo.toml", ON_BESIDE) => ISLE_ON_BESIDE,
        ("beside/ryo.toml", LIBRARY | ON_ISLE | ON_BESIDE) => UI,
        (_, text) => text,
    }
}

/// An open document, as the editor knows it.
#[derive(Debug, Clone)]
struct Open {
    uri: String,
    version: i64,
    text: &'static str,
}

/// What there is.
struct World {
    files: Files,
    disk: BTreeMap<&'static str, &'static str>,
    open: BTreeMap<&'static str, Open>,
    utf_8: bool,
    folder: bool,
}

/// The directories above a file, from the innermost, of those that there are.
fn directories(name: &str) -> Vec<&'static str> {
    let all = ["w/isle/docks", "w/isle", "w/docks", "w/.old", "w", "beside"];
    let above = |directory: &&str| {
        name.strip_prefix(directory)
            .is_some_and(|rest| rest.starts_with('/'))
    };
    all.into_iter().filter(above).collect()
}

/// Where a byte of a text is, counted character by character.
fn position(text: &str, offset: usize, utf_8: bool, open: bool) -> Value {
    let shift = match (open, utf_8) {
        (false, _) => 0,
        (true, true) => 3,
        (true, false) => 1,
    };
    let (mark, text) = match text.strip_prefix('\u{feff}') {
        Some(text) => (shift, text),
        None => (0, text),
    };
    let (mut line, mut column, mut before) = (0, mark, ' ');
    for (at, one) in text.char_indices() {
        if at >= offset {
            break;
        }
        // The two characters of one end are counted when the second is there.
        match one {
            '\n' if before == '\r' => {}
            '\n' | '\r' => {
                line += 1;
                column = 0;
            }
            _ if utf_8 => column += one.len_utf8(),
            _ => column += one.len_utf16(),
        }
        before = one;
    }
    json!({"line": line, "character": column})
}

impl World {
    fn uri(&self, file: usize, other: bool) -> String {
        let name = NAMES[file];
        match other {
            false => uri(&self.files.path(name)),
            // Through a directory that is not there, and with an escape that
            // nobody needs.
            true => {
                let (above, last) = name.rsplit_once('/').unwrap();
                let first = last.as_bytes()[0];
                let last = uri(std::path::Path::new(&last[1..]))["file://".len()..].to_owned();
                format!("{}/x/.././%{first:02x}{last}", self.files.uri(above))
            }
        }
    }

    /// All texts as they count now.
    fn texts(&self) -> BTreeMap<&'static str, &'static str> {
        let open = self.open.iter().map(|(&name, one)| (name, one.text));
        self.disk
            .iter()
            .map(|(&name, &text)| (name, text))
            .chain(open)
            .collect()
    }

    /// The texts as the check of a package reads them: from the disk outside of
    /// it, and in a package inside that it depends on.
    fn read_by(&self, package: &str) -> BTreeMap<&'static str, &'static str> {
        let texts = self.texts();
        let on_isle = package == "w"
            && texts.get("w/ryo.toml") == Some(&ON_ISLE)
            && texts.contains_key("w/isle/ryo.toml");
        let is_own = |name: &str| {
            let above = directories(name);
            above.contains(&package) && !(on_isle && above.contains(&"w/isle"))
        };
        let own = texts.iter().filter(|(name, _)| is_own(name));
        let disk = self.disk.iter().filter(|(name, _)| !is_own(name));
        own.chain(disk).map(|(&name, &text)| (name, text)).collect()
    }

    /// Whether the editor has another text of a file than a check has read.
    fn differs(&self, name: &str, read: &str) -> bool {
        let plain = |text: &str| text.trim_start_matches('\u{feff}').to_owned();
        let open = self.open.get(name);
        open.is_some_and(|open| plain(open.text) != plain(read))
    }

    /// The packages that are kept.
    fn kept(&self) -> BTreeSet<&'static str> {
        let texts = self.texts();
        let is_package = |one: &&str| texts.contains_key(&*format!("{one}/ryo.toml"));
        let mut kept = BTreeSet::new();
        for name in self.open.keys() {
            let above = directories(name);
            let nearest = above.iter().copied().find(|one| is_package(one));
            let folder = above.iter().copied().find(|&one| one == "w" && self.folder);
            kept.insert(nearest.or(folder).unwrap_or(above[0]));
        }
        if self.folder && is_package(&"w") {
            kept.insert("w");
        }
        kept
    }

    /// What has to be published: by URI, without the lists that are empty.
    fn expected(&self) -> BTreeMap<String, Vec<Value>> {
        let mut files: BTreeMap<String, Vec<Vec<Value>>> = BTreeMap::new();
        for package in self.kept() {
            let texts = self.read_by(package);
            let all: Vec<(&str, &str)> = texts.iter().map(|(&name, &text)| (name, text)).collect();
            let directory = Files::new(&all);
            let root = directory.path(package);
            std::fs::create_dir_all(&root).unwrap();
            let checked = check_at(&DiskLayer::new(&root), &root).unwrap();
            let loaded = checked.dependencies.len().min(2);
            LOADED[loaded].fetch_add(1, Ordering::Relaxed);
            let mut lists: BTreeMap<String, (BTreeSet<FileId>, Vec<Value>)> = BTreeMap::new();
            for one in &checked.diagnostics {
                let place = |span: ryo_base::Span| {
                    let source = checked.sources.file(span.file);
                    let name = plain(&format!("{package}/{}", source.name()));
                    let open = self.open.get(&*name);
                    // Of a file that is not there, only the beginning is known.
                    let text = texts.get(&*name).copied().unwrap_or("");
                    // Whether there is a mark is for the editor to say.
                    let mark = open.is_some_and(|open| open.text.starts_with('\u{feff}'));
                    let text = text.trim_start_matches('\u{feff}');
                    let text = format!("{}{text}", if mark { "\u{feff}" } else { "" });
                    let at = |offset: u32| position(&text, offset as usize, self.utf_8, mark);
                    let range =
                        json!({"start": at(span.range.start()), "end": at(span.range.end())});
                    (name, range)
                };
                let is_library = |span: ryo_base::Span| {
                    let name = checked.sources.file(span.file).name();
                    name.starts_with(".std/") || name.ends_with(".sig")
                };
                assert!(
                    !is_library(one.span()),
                    "nothing in here makes the library wrong"
                );
                let (name, range) = place(one.span());
                let related = one.related().iter().filter(|one| !is_library(one.span)).map(|one| {
                    let (name, range) = place(one.span);
                    json!({"location": {"uri": self.published(&name), "range": range}, "message": one.message})
                });
                let related: Vec<Value> = related.collect();
                let hints: Vec<String> = one
                    .hints()
                    .iter()
                    .map(|hint| format!("\nhint: {hint}"))
                    .collect();
                let mut value = json!({
                    "range": range,
                    "severity": if one.is_error() { 1 } else { 2 },
                    "code": one.code().id(),
                    "source": "ryo",
                    "message": format!("{}{}", one.message(), hints.concat()),
                });
                if !related.is_empty() {
                    value["relatedInformation"] = json!(related);
                }
                let (ids, list) = lists.entry(name).or_default();
                ids.insert(one.span().file);
                list.push(value);
            }
            // One above a file has a say also if it has nothing to say.
            for above in all_names().filter(|one| directories(one).contains(&package)) {
                lists.entry(above.to_owned()).or_default();
            }
            for (name, (ids, mut list)) in lists {
                let read = texts.get(&*name).copied().unwrap_or("");
                if !list.is_empty() && self.differs(&name, read) {
                    continue;
                }
                if ids.len() > 1 {
                    sort(&mut list);
                }
                files.entry(name).or_default().push(list);
            }
        }
        let one = |(name, mut lists): (String, Vec<Vec<Value>>)| {
            // A list of one package has the order of the check.
            let several = lists.len() > 1;
            let mut list = lists.swap_remove(0);
            list.extend(lists.into_iter().flatten());
            if several {
                sort(&mut list);
            }
            (self.published(&name), list)
        };
        let all = files.into_iter().map(one);
        all.filter(|(_, list)| !list.is_empty()).collect()
    }

    /// The URI that a file is published under.
    fn published(&self, name: &str) -> String {
        match self.open.get(name) {
            Some(open) => open.uri.clone(),
            None => uri(&self.files.path(name)),
        }
    }
}

/// The files that a list can be about: `ryo.toml` also if it is not there.
fn all_names() -> impl Iterator<Item = &'static str> {
    NAMES.into_iter().chain([
        "w/docks/ryo.toml",
        "w/.old/ryo.toml",
        "w/isle/docks/ryo.toml",
    ])
}

/// A name without `.` and `..`.
fn plain(name: &str) -> String {
    let mut names: Vec<&str> = Vec::new();
    for one in name.split('/') {
        match one {
            "." => {}
            ".." => drop(names.pop()),
            one => names.push(one),
        }
    }
    names.join("/")
}

/// By range, code and message, each once.
fn sort(list: &mut Vec<Value>) {
    let key = |one: &Value| {
        let at = |end: &str, unit: &str| one["range"][end][unit].as_u64().unwrap();
        let text = |name: &str| one[name].as_str().unwrap().to_owned();
        (
            (at("start", "line"), at("start", "character")),
            (at("end", "line"), at("end", "character")),
            (text("code"), text("message"), one.to_string()),
        )
    };
    list.sort_by_key(key);
    list.dedup();
}

/// What the client has, in the same form.
fn found(client: &Client) -> BTreeMap<String, Vec<Value>> {
    let some = client
        .published
        .iter()
        .filter(|(_, one)| !one.list.is_empty());
    some.map(|(uri, one)| (uri.clone(), one.list.clone()))
        .collect()
}

fn play(run: &Run) -> Result<(), TestCaseError> {
    let mut world = World {
        files: Files::new(&[]),
        disk: BTreeMap::new(),
        open: BTreeMap::new(),
        utf_8: run.utf_8,
        folder: run.folder,
    };
    for (file, one) in run.disk.iter().enumerate() {
        if let Some(one) = one {
            world.disk.insert(NAMES[file], text(file, *one));
            world.files.write(NAMES[file], text(file, *one));
        }
    }
    let mut client = Client::with(ryo_lsp::serve);
    let encoding = if run.utf_8 { "utf-8" } else { "utf-16" };
    let folders = if run.folder {
        json!([{"uri": world.files.uri("w"), "name": "w"}])
    } else {
        json!([])
    };
    client.initialize(json!({
        "capabilities": {
            "general": {"positionEncodings": [encoding]},
            "textDocument": {"publishDiagnostics": {"relatedInformation": true}},
        },
        "workspaceFolders": folders,
    }));
    settled(&mut client, &world, "the beginning")?;
    for (version, (step, waits)) in (1..).zip(&run.steps) {
        match *step {
            Step::Open(file, one, other) => {
                let (uri, text) = (world.uri(file, other), text(file, one));
                client.open(&uri, version, text);
                world.open.insert(NAMES[file], Open { uri, version, text });
            }
            Step::Change(file, one, other) => {
                client.change(&world.uri(file, other), version, text(file, one));
                if let Some(open) = world.open.get_mut(NAMES[file]) {
                    (open.version, open.text) = (version, text(file, one));
                }
            }
            Step::Close(file, other) => {
                client.close(&world.uri(file, other));
                world.open.remove(NAMES[file]);
            }
            Step::Write(file, one) => {
                world.files.write(NAMES[file], text(file, one));
                world.disk.insert(NAMES[file], text(file, one));
                client.watched(&[&world.uri(file, false)]);
            }
            Step::Remove(file) => {
                if world.disk.remove(NAMES[file]).is_some() {
                    world.files.remove(NAMES[file]);
                }
                // A dependency without files is one that is not there. The disk
                // of the model has no empty directories.
                for one in ["w/isle/docks", "w/isle", "beside"] {
                    let _ = std::fs::remove_dir(world.files.path(one));
                }
                client.watched(&[&world.uri(file, false)]);
            }
            Step::Lock(inside) => {
                let package = if inside { "w/isle" } else { "w" };
                let texts = world.texts();
                let manifest = texts.get(&*format!("{package}/ryo.toml"));
                let entry = LOCKS.iter().find(|one| Some(&one.0) == manifest);
                // Without a dependency there is nothing to make it for, and
                // without its directory neither.
                let Some((_, name, directory, path)) = entry else {
                    continue;
                };
                let mut all = vec![(*name, *directory, *path)];
                // The one inside can have one itself, and the lock is about both.
                let isle = texts.get("w/isle/ryo.toml");
                if *directory == "w/isle" && isle == Some(&ISLE_ON_BESIDE) {
                    all.push(("ui", "beside", "../beside"));
                }
                let entry = |(name, directory, path): &(&str, &str, &str)| {
                    let layer = DiskLayer::new(world.files.path(directory));
                    let hash = contents_hash(&layer).ok()?;
                    let names = format!("name = \"{name}\"\npath = \"{path}\"");
                    Some(format!(
                        "\n[[package]]\n{names}\nhash = \"sha256:{hash}\"\n"
                    ))
                };
                let entries: Option<Vec<String>> = all.iter().map(entry).collect();
                let Some(entries) = entries else { continue };
                let text = format!("version = 1\n{}", entries.concat());
                let lock = ["w/ryo.lock", "w/isle/ryo.lock"][usize::from(inside)];
                world.files.write(lock, &text);
                world.disk.insert(lock, text.leak());
                client.watched(&[&world.files.uri(lock)]);
            }
        }
        if *waits {
            settled(&mut client, &world, step)?;
        }
    }
    // What was right a moment ago can be so by chance, between two messages or
    // two checks. A package that has seen these files, the last that are opened,
    // has nothing left to be checked for, so that is how it stays.
    for (version, name) in (1000..).zip(LAST) {
        let uri = uri(&world.files.path(name));
        client.open(&uri, version, "");
        let text = "";
        world.open.insert(name, Open { uri, version, text });
    }
    settled(&mut client, &world, "the end")?;
    client.shut_down();
    prop_assert_eq!(found(&client), world.expected());
    Ok(())
}

/// Waits until everything is published as it has to be.
fn settled(
    client: &mut Client,
    world: &World,
    after: impl std::fmt::Debug,
) -> Result<(), TestCaseError> {
    let expected = world.expected();
    let new = |client: &Client, open: &Open| {
        let published = client.published.get(&open.uri);
        published.is_some_and(|one| one.version == Some(open.version))
    };
    let result = client.wait(client::PATIENCE, |client| {
        let right = world.open.values().all(|open| new(client, open)) && found(client) == expected;
        right.then_some(())
    });
    result.map_err(|why| {
        let (found, open) = (found(client), &world.open);
        TestCaseError::fail(format!(
            "after {after:?}\nexpected {expected:#?}\nfound {found:#?}\nopen {open:#?}\n{why}"
        ))
    })
}

#[test]
fn what_is_published_is_what_a_check_says_of_the_same_texts() {
    // The server waits before it checks, so several of them run side by side.
    // Each run is long: `PROPTEST_CASES` counts for a few of them, and at most
    // for a minute.
    let cases = (Config::default().cases / 6).min(160);
    let config = || Config {
        cases,
        max_shrink_iters: 40,
        // Each step of it waits for something that does not come.
        max_shrink_time: 20_000,
        failure_persistence: None,
        ..Config::default()
    };
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let runs = TestRunner::new(config()).run(&run(), |run| play(&run));
                runs.unwrap_or_else(|why| panic!("{why}"));
            });
        }
    });
    // Else the lock was hardly ever right, and little here is about dependencies.
    let [none, one, two] = LOADED.each_ref().map(|one| one.load(Ordering::Relaxed));
    println!("loaded dependencies: none {none} times, one {one} times, two {two} times");
    assert!((one * 200).min(two * 100) >= none || cases < 20);
}

#[test]
fn the_model_counts_positions_as_the_protocol_does() {
    let at = |text, offset, utf_8, open| {
        let position = position(text, offset, utf_8, open);
        (
            position["line"].as_u64().unwrap(),
            position["character"].as_u64().unwrap(),
        )
    };
    let text = "\u{feff}é𝄞\r\n\r𝄞x\n";
    let ends = [
        (0, (0, 0)),
        (6, (0, 3)),
        (7, (1, 0)),
        (8, (1, 0)),
        (9, (2, 0)),
        (14, (2, 3)),
    ];
    for (offset, expected) in ends {
        assert_eq!(at(text, offset, false, false), expected, "{offset}");
    }
    assert_eq!(at(text, 6, true, true), (0, 9));
    assert_eq!(at(text, 6, false, true), (0, 4));
}
