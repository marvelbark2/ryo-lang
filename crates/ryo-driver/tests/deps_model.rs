//! Graphs of packages in memory, checked against a naive model (§25.5).
//!
//! The model was written before the code. It says of a small world which
//! packages are loaded, in which order, what each name for one leads to, and
//! which rule refuses the others. It shares nothing with the code but its
//! public functions: the check, the layer in memory and SHA-256.
//!
//! Where the code goes through a list, the model grows a set until it stays as
//! it is; and what the code finds with a stack, it finds by recursion. So
//! they have little chance to be wrong together.

use ryo_driver::check::{Checked, FileLayer, MemoryLayer, check};
use ryo_driver::deps::contents_hash;
use ryo_driver::deps::sha256::sha256;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

/// Numbers that look random and depend on nothing but the seed (SplitMix64).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, end: usize) -> usize {
        usize::try_from(self.next() % end as u64).expect("it is below `end`")
    }

    /// True in so many of a hundred cases.
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for at in (1..items.len()).rev() {
            items.swap(at, self.below(at + 1));
        }
    }
}

type Files = BTreeMap<String, Vec<u8>>;

/// Where a package comes from.
#[derive(Clone, PartialEq)]
enum From {
    /// A directory of the application, empty for the application itself.
    Inside(String),
    /// An address, with the key and the text of its pin.
    Fetched(String, &'static str, String),
}

/// What a dependency is written as.
#[derive(Clone, Copy, PartialEq)]
enum Written {
    /// As the source of the package.
    Well,
    /// By an address that is none.
    BadAddress,
    /// By a path to the application itself.
    ToTheApplication,
    /// By a revision that is cut short.
    ShortRevision,
}

struct Edge {
    key: String,
    to: usize,
    written: Written,
}

/// What is wrong with the entry of a package in `ryo.lock`.
#[derive(Clone, Copy, PartialEq)]
enum Entry {
    Right,
    None,
    OtherHash,
    OtherName,
    OtherRevision,
}

/// What is wrong with the stored copy of a fetched package.
#[derive(Clone, Copy, PartialEq)]
enum Copy {
    Right,
    None,
    Changed,
    Cut,
}

/// What is wrong with `ryo.lock` as a whole.
#[derive(Clone, Copy, PartialEq)]
enum Lock {
    There,
    None,
    OtherVersion,
}

struct Planned {
    from: From,
    /// Its name, if its `ryo.toml` gives it one.
    name: Option<String>,
    is_application: bool,
    has_description: bool,
    has_route: bool,
    edges: Vec<Edge>,
    entry: Entry,
    copy: Copy,
}

/// The packages, the application first.
struct World {
    packages: Vec<Planned>,
    lock: Lock,
}

const APPLICATION: &str = "harbour";

fn world(random: &mut Random) -> World {
    let count = 1 + random.below(12);
    let mut packages: Vec<Planned> = Vec::new();
    for at in 0..count {
        let from = if at == 0 {
            From::Inside(String::new())
        } else if random.chance(50) {
            // Now and then in the directory of another one.
            let around: Vec<String> = packages[1..]
                .iter()
                .filter_map(|one| match &one.from {
                    From::Inside(directory) => Some(directory.clone()),
                    From::Fetched(..) => None,
                })
                .collect();
            let around = match around.len() {
                some @ 1.. if random.chance(15) => around[random.below(some)].clone(),
                _ => "vendor".to_owned(),
            };
            From::Inside(format!("{around}/p{at}"))
        } else {
            let address = format!("https://git.example/p{at}.git");
            if random.chance(50) {
                From::Fetched(address, "tag", format!("v{at}"))
            } else {
                From::Fetched(address, "rev", format!("{at:040x}"))
            }
        };
        let name = match random.below(100) {
            _ if at == 0 => Some(APPLICATION.to_owned()),
            0..=3 => Some(APPLICATION.to_owned()),
            4..=5 if at > 1 => packages[1 + random.below(at - 1)].name.clone(),
            6..=8 => None,
            _ => Some(format!("package_{}", (at * 7) % 13)),
        };
        packages.push(Planned {
            from,
            name,
            is_application: at == 0 && random.chance(80) || at > 0 && random.chance(4),
            has_description: at == 0 || !random.chance(4),
            has_route: random.chance(15),
            edges: Vec::new(),
            entry: match random.below(100) {
                0..=2 => Entry::None,
                3..=5 => Entry::OtherHash,
                6..=8 => Entry::OtherName,
                9..=12 => Entry::OtherRevision,
                _ => Entry::Right,
            },
            copy: match random.below(100) {
                0..=2 => Copy::None,
                3..=5 => Copy::Changed,
                6..=8 => Copy::Cut,
                _ => Copy::Right,
            },
        });
    }
    // Half of the worlds have as many edges as a tree or a few more, others are
    // full of circles.
    let density = [120, 150, 250, 400][random.below(4)] / count;
    for package in &mut packages {
        let mut names: Vec<usize> = (0..count).collect();
        random.shuffle(&mut names);
        for (to, name) in names.iter().enumerate().skip(1) {
            if !random.chance(density.min(90)) {
                continue;
            }
            let written = match random.below(100) {
                0..=1 => Written::BadAddress,
                2..=3 => Written::ToTheApplication,
                4..=5 => Written::ShortRevision,
                _ => Written::Well,
            };
            let key = format!("dep_{name:02}");
            package.edges.push(Edge { key, to, written });
        }
    }
    let lock = match random.below(100) {
        0..=2 => Lock::None,
        3..=4 => Lock::OtherVersion,
        _ => Lock::There,
    };
    World { packages, lock }
}

/// `ryo.toml` of a package.
fn description(world: &World, at: usize) -> String {
    let package = &world.packages[at];
    let mut text = "[package]\nedition = \"1\"\n".to_owned();
    if let Some(name) = &package.name {
        writeln!(text, "name = \"{name}\"").unwrap();
    }
    if package.is_application {
        text +=
            "\n[app]\norigin = \"http://a.test\"\nsecret = \"not a real one, but long enough\"\n";
    } else {
        text += "kind = \"lib\"\n";
    }
    text += "\n[dependencies]\n";
    // The way up to the application. For a fetched package it leads nowhere,
    // which nobody ought to find out.
    let up = match &package.from {
        From::Inside(directory) if at > 0 => "../".repeat(directory.split('/').count()),
        _ => String::new(),
    };
    for Edge { key, to, written } in &package.edges {
        let value = match (written, &world.packages[*to].from) {
            (Written::BadAddress, _) => {
                "git = \"http://git.example/a.git\", tag = \"v1\"".to_owned()
            }
            (Written::ToTheApplication, _) => format!("path = \"{up}.\""),
            (Written::ShortRevision, _) => {
                "git = \"https://git.example/a.git\", rev = \"3f9a0c1\"".to_owned()
            }
            (Written::Well, From::Inside(directory)) => format!("path = \"{up}{directory}\""),
            (Written::Well, From::Fetched(address, pin, text)) => {
                format!("git = \"{address}\", {pin} = \"{text}\"")
            }
        };
        writeln!(text, "{key} = {{ {value} }}").unwrap();
    }
    text
}

/// The files that a package has for itself, by their paths from its root.
fn own_files(world: &World, at: usize) -> Files {
    let package = &world.packages[at];
    let mut files = Files::new();
    if package.has_description {
        files.insert("ryo.toml".to_owned(), description(world, at).into_bytes());
    }
    let mut code = format!("pub fn f{at}() -> int {{ {at} }}\n");
    // The files of a package in a directory of the application are modules of
    // the application too, which does not know these names.
    let is_alone = at == 0 || matches!(package.from, From::Fetched(..));
    for (nth, edge) in package.edges.iter().enumerate().filter(|_| is_alone) {
        // A name that leads nowhere has its report, and here is none.
        writeln!(code, "fn u{nth}() -> int {{ {}.f{}() }}", edge.key, edge.to).unwrap();
    }
    files.insert("main.ryo".to_owned(), code.into_bytes());
    files.insert(
        format!("more/m{at}.ryo"),
        format!("fn m{at}() {{}}\n").into_bytes(),
    );
    if package.has_route {
        let route = format!("get \"/{at}\" () {{ \"\" }}\n");
        files.insert("route.ryo".to_owned(), route.into_bytes());
    }
    files
}

/// The files below a directory, by their paths from there.
fn below(files: &Files, directory: &str) -> Files {
    let prefix = format!("{directory}/");
    let inner = |(path, bytes): (&String, &Vec<u8>)| {
        Some((path.strip_prefix(&prefix)?.to_owned(), bytes.clone()))
    };
    files.iter().filter_map(inner).collect()
}

/// The hash of contents, straight from what is said of it.
fn hash_of(files: &Files) -> String {
    let mut paths: Vec<&String> = files.keys().collect();
    paths.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    let mut lines = String::new();
    for path in paths {
        let parts: Vec<&str> = path.split('/').collect();
        if parts
            .iter()
            .any(|part| [".git", ".ryo", ".DS_Store"].contains(part))
        {
            continue;
        }
        writeln!(lines, "{}  {path}", sha256(&files[path])).unwrap();
    }
    sha256(lines.as_bytes()).to_string()
}

/// Everything on the disk of a world, and what the model has to know of it.
struct Laid {
    files: Files,
    /// The hash that `ryo.lock` has for each package, and that of what is
    /// really there, if anything is.
    locked: Vec<String>,
    found: Vec<Option<String>>,
}

fn lay(world: &World, random: &mut Random) -> Laid {
    let mut files = Files::new();
    for (at, package) in world.packages.iter().enumerate() {
        if let From::Inside(directory) = &package.from {
            for (path, bytes) in own_files(world, at) {
                let path = if at == 0 {
                    path
                } else {
                    format!("{directory}/{path}")
                };
                files.insert(path, bytes);
            }
        }
    }
    let mut laid = Laid {
        locked: vec![String::new()],
        found: vec![None],
        files: files.clone(),
    };
    for (at, package) in world.packages.iter().enumerate().skip(1) {
        let contents = match &package.from {
            From::Inside(directory) => below(&files, directory),
            From::Fetched(..) => own_files(world, at),
        };
        let right = hash_of(&contents);
        let locked = match package.entry {
            Entry::OtherHash => sha256(right.as_bytes()).to_string(),
            _ => right.clone(),
        };
        let found = match (&package.from, package.copy) {
            (From::Inside(_), _) => Some(right),
            (From::Fetched(..), Copy::None) => None,
            (From::Fetched(..), copy) => {
                let mut stored = contents;
                match copy {
                    Copy::Changed => stored.get_mut("main.ryo").unwrap().push(b'\n'),
                    Copy::Cut => drop(stored.remove("main.ryo")),
                    _ => {}
                }
                let found = hash_of(&stored);
                for (path, bytes) in stored {
                    laid.files
                        .insert(format!(".ryo/deps/{right}/{path}"), bytes);
                }
                // The entry says where to look.
                (locked == right).then_some(found)
            }
        };
        laid.locked.push(locked);
        laid.found.push(found);
    }
    if world.lock != Lock::None {
        let lock = lock_file(world, &laid.locked, random);
        laid.files.insert("ryo.lock".to_owned(), lock.into_bytes());
    }
    laid
}

fn lock_file(world: &World, locked: &[String], random: &mut Random) -> String {
    let mut entries = Vec::new();
    for (at, package) in world.packages.iter().enumerate().skip(1) {
        let Some(name) = name_in_lock(package, at) else {
            continue;
        };
        let source = match &package.from {
            From::Inside(directory) => format!("path = \"{directory}\""),
            From::Fetched(address, pin, text) => {
                let revision = match (pin, package.entry) {
                    (&"rev", Entry::OtherRevision) => "f".repeat(40),
                    (&"rev", _) => text.clone(),
                    _ => format!("{:040x}", at * 1000),
                };
                format!("git = \"{address}\"\n{pin} = \"{text}\"\nrevision = \"{revision}\"")
            }
        };
        let hash = &locked[at];
        entries.push(format!(
            "\n[[package]]\nname = \"{name}\"\n{source}\nhash = \"sha256:{hash}\"\n"
        ));
    }
    random.shuffle(&mut entries);
    let version = if world.lock == Lock::OtherVersion {
        2
    } else {
        1
    };
    format!("version = {version}\n{}", entries.concat())
}

/// The name in the entry of a package; `None` if there is no entry.
fn name_in_lock(package: &Planned, at: usize) -> Option<String> {
    match package.entry {
        Entry::None => None,
        Entry::OtherName => Some(format!("other_{at}")),
        // An entry has to have a name, also that of a package without one.
        _ => Some(package.name.clone().unwrap_or(format!("nameless_{at}"))),
    }
}

/// What becomes of a dependency.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Verdict {
    Loaded,
    Circle,
    BadAddress,
    HoldsTheApplication,
    PathInFetched,
    LockIsWrong,
    ShortRevision,
    NoLock,
    NoEntry,
    OtherRevision,
    NoCopy,
    OtherContents,
    NoDescription,
    Nameless,
    OtherName,
    Application,
    NameOfTheApplication,
}

/// The rule that a verdict is reported under, if it is.
fn rule(verdict: Verdict) -> Option<&'static str> {
    Some(match verdict {
        Verdict::Loaded | Verdict::LockIsWrong | Verdict::Nameless => return None,
        Verdict::Circle
        | Verdict::BadAddress
        | Verdict::HoldsTheApplication
        | Verdict::PathInFetched => "R-25.5-1",
        Verdict::ShortRevision
        | Verdict::NoLock
        | Verdict::NoEntry
        | Verdict::OtherRevision
        | Verdict::NoCopy
        | Verdict::OtherContents
        | Verdict::OtherName => "R-25.5-2",
        Verdict::NoDescription => "R-4.1-1",
        Verdict::Application => "R-25.2-T1-2",
        Verdict::NameOfTheApplication => "R-25.2-T1-1",
    })
}

struct Model<'a> {
    world: &'a World,
    laid: &'a Laid,
    /// Whether two entries of the lock have one name, or it is of another
    /// version.
    lock_is_wrong: bool,
}

impl Model<'_> {
    fn new<'a>(world: &'a World, laid: &'a Laid) -> Model<'a> {
        let packages = world.packages.iter().enumerate().skip(1);
        let names: Vec<String> = packages
            .filter_map(|(at, one)| name_in_lock(one, at))
            .collect();
        let different: BTreeSet<&String> = names.iter().collect();
        let doubled = different.len() < names.len();
        Model {
            world,
            laid,
            lock_is_wrong: world.lock == Lock::OtherVersion || world.lock == Lock::There && doubled,
        }
    }

    fn is_fetched(&self, at: usize) -> bool {
        matches!(self.world.packages[at].from, From::Fetched(..))
    }

    /// What becomes of a dependency, circles aside.
    fn verdict(&self, of: usize, edge: &Edge) -> Verdict {
        let package = &self.world.packages[edge.to];
        let is_path = match edge.written {
            Written::ToTheApplication => true,
            Written::BadAddress | Written::ShortRevision => false,
            Written::Well => !self.is_fetched(edge.to),
        };
        if edge.written == Written::BadAddress {
            Verdict::BadAddress
        } else if is_path && self.is_fetched(of) {
            Verdict::PathInFetched
        } else if edge.written == Written::ToTheApplication {
            Verdict::HoldsTheApplication
        } else if self.lock_is_wrong {
            Verdict::LockIsWrong
        } else if edge.written == Written::ShortRevision {
            Verdict::ShortRevision
        } else if self.world.lock == Lock::None {
            Verdict::NoLock
        } else if package.entry == Entry::None {
            Verdict::NoEntry
        } else if package.entry == Entry::OtherRevision
            && matches!(package.from, From::Fetched(_, "rev", _))
        {
            Verdict::OtherRevision
        } else if self.laid.found[edge.to].is_none() {
            Verdict::NoCopy
        } else if self.laid.found[edge.to].as_ref() != Some(&self.laid.locked[edge.to]) {
            Verdict::OtherContents
        } else if !package.has_description {
            Verdict::NoDescription
        } else if package.name.is_none() {
            Verdict::Nameless
        } else if package.entry == Entry::OtherName {
            Verdict::OtherName
        } else if package.is_application {
            Verdict::Application
        } else if package.name.as_deref() == Some(APPLICATION) {
            Verdict::NameOfTheApplication
        } else {
            Verdict::Loaded
        }
    }

    /// The packages of the program: those that can be reached through ones that
    /// are in it.
    fn loaded(&self) -> BTreeSet<usize> {
        let mut inside = BTreeSet::from([0]);
        loop {
            let mut grown = inside.clone();
            for &of in &inside {
                for edge in &self.world.packages[of].edges {
                    if self.verdict(of, edge) == Verdict::Loaded {
                        grown.insert(edge.to);
                    }
                }
            }
            if grown == inside {
                return inside;
            }
            inside = grown;
        }
    }

    /// The places of the keys that close a circle.
    fn circles(&self) -> BTreeSet<(usize, usize)> {
        fn visit(
            model: &Model<'_>,
            at: usize,
            way: &mut Vec<usize>,
            done: &mut BTreeSet<usize>,
            closing: &mut BTreeSet<(usize, usize)>,
        ) {
            way.push(at);
            let edges = &model.world.packages[at].edges;
            let mut order: Vec<usize> = (0..edges.len()).collect();
            order.sort_by_key(|&one| &edges[one].key);
            for one in order {
                let edge = &edges[one];
                if model.verdict(at, edge) != Verdict::Loaded {
                    continue;
                }
                if way.contains(&edge.to) {
                    closing.insert((at, one));
                } else if !done.contains(&edge.to) {
                    visit(model, edge.to, way, done, closing);
                }
            }
            way.pop();
            done.insert(at);
        }
        let mut closing = BTreeSet::new();
        visit(self, 0, &mut Vec::new(), &mut BTreeSet::new(), &mut closing);
        closing
    }

    /// The directory of a package as the names of its files have it, `./` left
    /// out.
    fn directory(&self, at: usize) -> String {
        match &self.world.packages[at].from {
            From::Inside(directory) if at == 0 => directory.clone(),
            From::Inside(directory) => format!("{directory}/"),
            From::Fetched(..) => format!(".ryo/deps/{}/", self.laid.locked[at]),
        }
    }
}

/// The names of dependencies, each with the package that it leads to.
type Edges = Vec<(String, Option<String>)>;

/// What is compared: the packages in their order, each with what the names of
/// its dependencies lead to; and each report as its rule and its file.
#[derive(Debug, PartialEq)]
struct Answer {
    packages: Vec<(String, Edges)>,
    reports: Vec<(String, String)>,
}

fn expected(world: &World, laid: &Laid, counted: &mut BTreeMap<String, usize>) -> Answer {
    let model = Model::new(world, laid);
    let loaded = model.loaded();
    let circles = model.circles();
    let mut reports = Vec::new();
    let mut packages = Vec::new();
    let mut nameless = BTreeSet::new();
    for &at in &loaded {
        let package = &world.packages[at];
        let here = format!("{}ryo.toml", model.directory(at));
        let mut edges = Vec::new();
        for (nth, edge) in package.edges.iter().enumerate() {
            let verdict = match model.verdict(at, edge) {
                Verdict::Loaded if circles.contains(&(at, nth)) => Verdict::Circle,
                other => other,
            };
            *counted.entry(format!("{verdict:?}")).or_default() += 1;
            if let Some(rule) = rule(verdict) {
                reports.push((rule.to_owned(), here.clone()));
            }
            if verdict == Verdict::Nameless {
                nameless.insert(edge.to);
            }
            let to = world.packages[edge.to].name.clone();
            let to = to.filter(|_| verdict == Verdict::Loaded);
            edges.push((edge.key.clone(), to));
        }
        edges.sort();
        packages.push((at, package.name.clone().unwrap(), edges));

        // What a library must not declare: a file of its own, or one of a
        // package in one of its directories.
        if !package.is_application {
            let directory = model.directory(at);
            for path in laid.files.keys() {
                let Some(rest) = path.strip_prefix(&directory) else {
                    continue;
                };
                if path.ends_with("route.ryo") && !rest.starts_with(".ryo/") {
                    *counted
                        .entry("a route in a library".to_owned())
                        .or_default() += 1;
                    reports.push(("R-25.5-4".to_owned(), path.clone()));
                }
            }
        }
    }
    for at in nameless {
        let here = format!("{}ryo.toml", model.directory(at));
        reports.push(("R-25.2-T1-1".to_owned(), here));
    }
    if model.lock_is_wrong && !world.packages[0].edges.is_empty() {
        *counted.entry("a wrong lock".to_owned()).or_default() += 1;
        reports.push(("R-25.5-2".to_owned(), "ryo.lock".to_owned()));
    }
    reports.sort();
    packages.sort_by_key(|(at, name, _)| (*at != 0, name.clone()));
    let packages = packages.into_iter().map(|(_, name, edges)| (name, edges));
    Answer {
        packages: packages.collect(),
        reports,
    }
}

fn answered(world: &World, checked: &Checked) -> Answer {
    let types = &checked.program.types;
    let names: Vec<String> = checked
        .program
        .packages()
        .iter()
        .map(|(_, one)| types.text(one.name).to_owned())
        .collect();
    let mut packages = Vec::new();
    for (at, one) in checked.dependencies.iter().enumerate() {
        assert_eq!(names[at + 1], one.package.name, "one order everywhere");
        let edges = one.package.dependencies.iter();
        let edges = edges.map(|to| (to.name.clone(), to.package.map(|one| names[one].clone())));
        packages.push((one.package.name.clone(), edges.collect()));
    }
    // Of the application only the names that lead nowhere are told.
    let unread: Vec<&str> = checked.unread_dependencies().collect();
    let mut edges: Edges = world.packages[0]
        .edges
        .iter()
        .map(|edge| {
            let to = world.packages[edge.to].name.clone();
            let to = to.filter(|_| !unread.contains(&edge.key.as_str()));
            (edge.key.clone(), to)
        })
        .collect();
    edges.sort();
    packages.insert(0, (names[0].clone(), edges));

    let mut reports: Vec<(String, String)> = checked
        .diagnostics
        .iter()
        .map(|one| {
            let mut file = checked.sources.file(one.span().file).name();
            while let Some(rest) = file.strip_prefix("./") {
                file = rest;
            }
            (one.rule().to_owned(), file.to_owned())
        })
        .collect();
    reports.sort();
    Answer { packages, reports }
}

#[test]
fn a_graph_of_packages_is_what_the_model_says() {
    let mut counted = BTreeMap::new();
    let mut sizes = BTreeMap::new();
    for seed in 0..4_000 {
        let mut random = Random(seed);
        let world = world(&mut random);
        let laid = lay(&world, &mut random);
        let layer: MemoryLayer = laid.files.clone().into_iter().collect();
        let checked = check(&layer).unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        let expected = expected(&world, &laid, &mut counted);
        let answered = answered(&world, &checked);
        assert_eq!(
            answered, expected,
            "seed {seed}: {:#?}",
            checked.diagnostics
        );
        *sizes.entry(answered.packages.len()).or_insert(0usize) += 1;
    }
    println!("{counted:#?}\npackages of a program: {sizes:?}");
    for kind in [
        "Loaded",
        "Circle",
        "BadAddress",
        "HoldsTheApplication",
        "PathInFetched",
        "LockIsWrong",
        "ShortRevision",
        "NoLock",
        "NoEntry",
        "OtherRevision",
        "NoCopy",
        "OtherContents",
        "NoDescription",
        "Nameless",
        "OtherName",
        "Application",
        "NameOfTheApplication",
        "a route in a library",
        "a wrong lock",
    ] {
        let times = counted.get(kind).copied().unwrap_or_default();
        assert!(times >= 100, "{kind} only occurs {times} times");
    }
    let large: usize = sizes.range(6..).map(|(_, times)| times).sum();
    assert!(
        large >= 200,
        "only {large} programs of six packages or more"
    );
}

/// Contents with paths that are taken, some of which do not count.
fn contents(random: &mut Random) -> Files {
    let parts = [
        "a",
        "b",
        "a.ryo",
        "a-b",
        "forms",
        "ryo.toml",
        ".git",
        ".ryo",
        ".DS_Store",
        ".gitignore",
        "ü",
        "ryo.lock",
    ];
    let mut files = Files::new();
    for _ in 0..random.below(8) {
        let depth = 1 + random.below(3);
        let path: Vec<&str> = (0..depth)
            .map(|_| parts[random.below(parts.len())])
            .collect();
        let bytes = (0..random.below(200)).map(|_| random.next().to_le_bytes()[0]);
        let bytes = bytes.collect();
        files.insert(path.join("/"), bytes);
    }
    // A path cannot be a file and a directory.
    let paths: Vec<String> = files.keys().cloned().collect();
    files.retain(|path, _| {
        let inside = format!("{path}/");
        !paths.iter().any(|other| other.starts_with(&inside))
    });
    files
}

fn counts(path: &str) -> bool {
    let left_out = |part: &str| [".git", ".ryo", ".DS_Store"].contains(&part);
    !path.split('/').any(left_out)
}

#[test]
fn whatever_changes_in_the_contents_changes_the_hash() {
    let hash = |files: &Files, seed: u64| {
        let layer: MemoryLayer = files.clone().into_iter().collect();
        let listed = layer.list(&mut |_| true).expect("memory can be read");
        assert_eq!(listed.len(), files.len());
        let hash = contents_hash(&layer).unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        assert_eq!(hash.to_string(), hash_of(files), "seed {seed}");
        hash
    };
    let mut counted: BTreeMap<(&str, bool), usize> = BTreeMap::new();
    for seed in 0..20_000 {
        let mut random = Random(seed);
        let before = contents(&mut random);
        let mut after = before.clone();
        let nth = random.below(before.len().max(1));
        let some = before.keys().nth(nth).cloned();
        let (kind, path) = match (random.below(4), some) {
            (0, Some(path)) if !before[&path].is_empty() => {
                let bytes = after.get_mut(&path).unwrap();
                let at = random.below(bytes.len());
                bytes[at] ^= 1 << random.below(8);
                ("a byte", path)
            }
            (1, Some(path)) => {
                let bytes = after.remove(&path).unwrap();
                let renamed = format!("{path}-renamed");
                after.insert(renamed.clone(), bytes);
                // `.git-renamed` counts, although `.git` does not.
                ("a name", if counts(&path) { path } else { renamed })
            }
            (2, Some(path)) => {
                after.remove(&path);
                ("a file less", path)
            }
            (3, _) => {
                let path = ["new", ".ryo/new", "z/.DS_Store", "z/new"][random.below(4)].to_owned();
                after.insert(path.clone(), Vec::new());
                ("a file more", path)
            }
            _ => continue,
        };
        let matters = counts(&path);
        *counted.entry((kind, matters)).or_default() += 1;
        let same = hash(&before, seed) == hash(&after, seed);
        assert_eq!(same, !matters, "seed {seed}: {kind}: {path}");
    }
    println!("{counted:?}");
    for kind in ["a byte", "a name", "a file less", "a file more"] {
        for matters in [true, false] {
            let times = counted.get(&(kind, matters)).copied().unwrap_or_default();
            assert!(times >= 500, "{kind}, {matters}: only {times} times");
        }
    }
}
