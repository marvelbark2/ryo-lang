//! Random work in an editor, against a model.
//!
//! A small package with a second one inside it, and a directory beside both.
//! Files are opened, changed, closed, written and removed, `ryo.toml` too, under
//! URIs that are spelled in two ways, some of it faster than anything can be
//! checked. When the editor waits, what is published has to be what
//! [`ryo_driver::check()`] says of the packages that are kept, when it reads them
//! from a directory that holds the same texts.
//!
//! The model is written apart from the server: it knows the packages from lists
//! of names, counts columns character by character, and builds the directory
//! anew for each package.

mod client;

use client::{Client, Files, uri};
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use ryo_driver::check::DiskLayer;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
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

/// The first is right, and there most of the time.
const MANIFESTS: [&str; 7] = [
    LIBRARY,
    LIBRARY,
    LIBRARY,
    "[package]\nname = \"isle\"\nedition = \"1\"\nkind = \"lib\"\n\n[dependencies]\nui = { path = \"../ui\" }\n",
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
    ];
    let disk = proptest::collection::vec(proptest::option::of(text()), NAMES.len());
    let steps = proptest::collection::vec((step, proptest::bool::weighted(0.6)), 1..20);
    (disk, any::<bool>(), proptest::bool::weighted(0.8), steps).prop_map(
        |(disk, utf_8, folder, steps)| Run {
            disk,
            utf_8,
            folder,
            steps,
        },
    )
}

fn text(file: usize, text: usize) -> &'static str {
    match NAMES[file].ends_with(".toml") {
        true => MANIFESTS[text % MANIFESTS.len()],
        false => SOURCES[text % SOURCES.len()],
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
        let texts = self.texts();
        let mut files: BTreeMap<String, Vec<Vec<Value>>> = BTreeMap::new();
        for package in self.kept() {
            let inside: Vec<(&str, &str)> = texts
                .iter()
                .filter_map(|(name, &text)| {
                    Some((name.strip_prefix(package)?.strip_prefix('/')?, text))
                })
                .collect();
            let directory = Files::new(&inside);
            let checked = ryo_driver::check(&DiskLayer::new(directory.path(""))).unwrap();
            let mut lists: BTreeMap<String, Vec<Value>> = BTreeMap::new();
            for one in &checked.diagnostics {
                let place = |span: ryo_base::Span| {
                    let source = checked.sources.file(span.file);
                    let name = format!("{package}/{}", source.name());
                    let open = self.open.contains_key(&*name);
                    // Of a file that is not there, only the beginning is known.
                    let text = texts.get(&*name).copied().unwrap_or("");
                    let at = |offset: u32| position(text, offset as usize, self.utf_8, open);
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
                lists.entry(name).or_default().push(value);
            }
            for (name, list) in lists {
                files.entry(name).or_default().push(list);
            }
        }
        let one = |(name, mut lists): (String, Vec<Vec<Value>>)| {
            // A list of one package has the order of the check, which only
            // matters if the other packages above the file say nothing at all
            // and are not there.
            let several = directories(&name)
                .iter()
                .filter(|one| self.kept().contains(*one))
                .count()
                > 1;
            let mut list = lists.swap_remove(0);
            list.extend(lists.into_iter().flatten());
            if several {
                sort(&mut list);
            }
            (self.published(&name), list)
        };
        files.into_iter().map(one).collect()
    }

    /// The URI that a file is published under.
    fn published(&self, name: &str) -> String {
        match self.open.get(name) {
            Some(open) => open.uri.clone(),
            None => uri(&self.files.path(name)),
        }
    }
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
                client.watched(&[&world.uri(file, false)]);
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
