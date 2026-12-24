//! The walk over the packages of an application (§25.5). The check and
//! `ryo deps` have it in common, so that they cannot differ in what they take
//! for one package or refuse; what differs is a [`Supply`].
//!
//! It goes breadth first from the application, through a list, the
//! dependencies of each package by name. So the first place that names a
//! package does not depend on the order in any `ryo.toml`, and a long chain
//! of packages costs no stack. Circles are looked for at the end, among the
//! packages that are there, by a walk in depth over places.
//!
//! What is wrong with a package itself is found once and said at each key
//! that names it: whoever mends one of them by naming another package has to
//! know that the others are still wrong.

use super::contents::{Contents, ContentsError};
use super::source::{self, BadPath, BadTag, Pin, Reach, Source};
use super::{LoadedPackage, MAX_PACKAGES};
use crate::check::{CheckError, FileLayer, PACKAGE_FILE, describe};
use crate::config::{self, DependencySource, GitPin, Located, Outline, PackageKind};
use ryo_base::{Code, Diagnostic, SourceDb, Span, codes};
use ryo_sema::package::{PackageFiles, load};
use std::collections::{BTreeMap, VecDeque};

/// What is wrong with a package, for each place that names it.
#[derive(Debug, Clone)]
pub(super) struct Fault {
    pub(super) code: Code,
    pub(super) message: String,
    pub(super) hint: String,
    pub(super) related: Option<(Span, String)>,
    /// Whether it is said where the source is written, and not at the name.
    pub(super) is_about_the_value: bool,
}

impl Fault {
    pub(super) fn new(code: Code, message: String, hint: impl Into<String>) -> Fault {
        Fault {
            code,
            message,
            hint: hint.into(),
            related: None,
            is_about_the_value: false,
        }
    }

    fn at(&self, span: Span) -> Diagnostic {
        let mut report = Diagnostic::new(self.code, span, self.message.clone());
        if let Some((span, what)) = &self.related {
            report = report.with_related(*span, what.clone());
        }
        report.with_hint(self.hint.clone())
    }
}

/// What a supply says of a source.
pub(super) enum Supplied {
    Here(Delivery),
    /// It cannot be used.
    Refused(Fault),
    /// It cannot be used, for a reason that has a report already.
    Silent,
}

/// The contents of a package, and where they lie.
pub(super) struct Delivery {
    pub(super) contents: Contents,
    /// What the names of its files begin with among the sources.
    pub(super) prefix: String,
    /// The name that it has to have, and what to do if it has another one.
    pub(super) name: Option<(String, String)>,
}

/// Where the walk gets its packages from.
pub(super) trait Supply {
    /// What ends the walk at once: nothing in a source is wrong then.
    type Trouble: From<CheckError>;

    /// Whether the source files are read too, and what the reader of `ryo.toml`
    /// finds is said whatever it is. If not, only what leaves the packages
    /// unknown is.
    const WHOLE: bool;

    /// Gives a package. `room` says whether the application can have one more.
    fn supply(&mut self, source: &Source, room: bool) -> Result<Supplied, Self::Trouble>;
}

/// A package of the graph, without the application.
pub(super) struct Node {
    pub(super) source: Source,
    pub(super) hash: super::sha256::Digest,
    pub(super) loaded: LoadedPackage,
}

/// The packages that were found.
pub(super) struct Graph {
    /// They are sorted by name.
    pub(super) nodes: Vec<Node>,
    /// The places of the application's own dependencies among them.
    pub(super) direct: Vec<Option<usize>>,
    pub(super) diagnostics: Vec<Diagnostic>,
}

/// The place of the application in the walk.
const APPLICATION: usize = 0;

/// Walks over the packages that the application with this outline leads to.
pub(super) fn walk<S: Supply>(
    application: &Outline,
    supply: &mut S,
    sources: &mut SourceDb,
) -> Result<Graph, S::Trouble> {
    let mut walk = Walk {
        sources,
        names: BTreeMap::new(),
        known: BTreeMap::new(),
        nodes: Vec::new(),
        edges: vec![vec![None; application.dependencies.len()]],
        diagnostics: Vec::new(),
    };
    if let Some(name) = &application.name {
        let place = name.report_span().unwrap_or(start(application));
        walk.names.insert(name.value.clone(), place);
    }
    let mut open = VecDeque::from([APPLICATION]);
    while let Some(at) = open.pop_front() {
        let here = walk.outline(application, at);
        let (from, fetched) = match at.checked_sub(1).map(|at| &walk.nodes[at].source) {
            None => (String::new(), false),
            Some(Source::Path(path)) => (path.clone(), false),
            Some(Source::Git { .. }) => (String::new(), true),
        };
        let dependencies = here.dependencies.clone();
        let nowhere = start(here);
        for (nth, one) in dependencies.iter().enumerate() {
            let key = key(one).unwrap_or(nowhere);
            let source = match judge(one, &from, fetched, key) {
                Ok(source) => source,
                Err(report) => {
                    walk.diagnostics.push(*report);
                    continue;
                }
            };
            if !walk.known.contains_key(&source) {
                let found = walk.find(&source, key, supply)?;
                if let Outcome::Taken(place) = found {
                    open.push_back(place);
                }
                walk.known.insert(source.clone(), found);
            }
            match &walk.known[&source] {
                Outcome::Taken(place) => walk.edges[at][nth] = Some(*place),
                Outcome::Refused(fault) => {
                    let value = value(one).filter(|_| fault.is_about_the_value);
                    walk.diagnostics.push(fault.at(value.unwrap_or(key)));
                }
                Outcome::Silent => {}
            }
        }
    }
    walk.open_circles(application);
    Ok(walk.sorted())
}

/// What became of a source.
enum Outcome {
    /// It has this place in the walk.
    Taken(usize),
    Refused(Fault),
    Silent,
}

struct Walk<'a> {
    sources: &'a mut SourceDb,
    /// The packages by name, each with the place that brought it in.
    names: BTreeMap<String, Span>,
    known: BTreeMap<Source, Outcome>,
    /// The packages as they were found. The place of each is one more, for the
    /// application is the first.
    nodes: Vec<Node>,
    /// What each dependency of each package leads to, by places.
    edges: Vec<Vec<Option<usize>>>,
    diagnostics: Vec<Diagnostic>,
}

impl Walk<'_> {
    fn outline<'a>(&'a self, application: &'a Outline, at: usize) -> &'a Outline {
        match at.checked_sub(1) {
            None => application,
            Some(at) => &self.nodes[at].loaded.outline,
        }
    }

    /// Looks at a package for the first time. `key` is what names it.
    fn find<S: Supply>(
        &mut self,
        source: &Source,
        key: Span,
        supply: &mut S,
    ) -> Result<Outcome, S::Trouble> {
        let room = self.nodes.len() + 1 < MAX_PACKAGES;
        let delivery = match supply.supply(source, room)? {
            Supplied::Here(delivery) => delivery,
            Supplied::Refused(fault) => return Ok(Outcome::Refused(fault)),
            Supplied::Silent => return Ok(Outcome::Silent),
        };
        let Delivery {
            contents,
            mut prefix,
            name: expected,
        } = delivery;
        let Ok(bytes) = contents.files.read(PACKAGE_FILE) else {
            let message = format!("there is no `{PACKAGE_FILE}` in {source}, so it is no package");
            let hint = "name the directory that holds the file; of a repository, it is the root";
            return Ok(Outcome::Refused(Fault::new(codes::CFG0009, message, hint)));
        };
        // A package can lie in the directory of another one, and its files then
        // have two names already.
        while self.is_taken(&prefix, &contents.paths) {
            prefix.insert_str(0, "./");
        }
        let read = self.sources.load(format!("{prefix}{PACKAGE_FILE}"), bytes);
        let read = read.map_err(CheckError::Source)?;
        let reading = config::read_for_check(self.sources, read.file);
        let outline = reading.outline;
        let found = read.diagnostics.into_iter().chain(reading.diagnostics);
        if S::WHOLE || outline.name.is_none() || !outline.dependencies_complete {
            self.diagnostics.extend(found);
        }
        let Some(name) = outline.name.as_ref().map(|one| one.value.clone()) else {
            return Ok(Outcome::Silent);
        };
        if let Some((expected, hint)) = expected
            && expected != name
        {
            let message = format!(
                "the package in {source} is `{name}`, and `{}` has it as `{expected}`",
                super::LOCK_FILE
            );
            return Ok(Outcome::Refused(Fault::new(codes::DEP0018, message, hint)));
        }
        if outline
            .kind
            .as_ref()
            .is_some_and(|kind| kind.value == PackageKind::App)
        {
            let message = format!("`{name}`, in {source}, is an application, and only a library");
            let message = message + " can be a dependency";
            let hint = "write `kind = \"lib\"` in its `ryo.toml`, if it is meant to be used so";
            return Ok(Outcome::Refused(Fault::new(codes::DEP0019, message, hint)));
        }
        if let Some(first) = self.names.get(&name) {
            let message = format!(
                "the package in {source} has the name `{name}`, as another one of this application"
            );
            let hint = "an application has one package of each name: name one source for it \
                 everywhere, or give one of the two another name";
            let mut fault = Fault::new(codes::DEP0020, message, hint);
            fault.related = Some((*first, format!("this is `{name}` already")));
            return Ok(Outcome::Refused(fault));
        }
        let package = describe(&outline);
        let files = if S::WHOLE {
            let without = &package.without_modules;
            load(&contents.files, without, &prefix, self.sources).map_err(CheckError::Load)?
        } else {
            nothing()
        };
        self.diagnostics.extend(files.diagnostics().cloned());
        self.names.insert(name, key);
        self.edges.push(vec![None; outline.dependencies.len()]);
        self.nodes.push(Node {
            source: source.clone(),
            hash: contents.hash,
            loaded: LoadedPackage {
                package,
                outline,
                files,
            },
        });
        Ok(Outcome::Taken(self.nodes.len()))
    }

    /// Whether one of the files that are read has its name among the sources.
    fn is_taken(&self, prefix: &str, paths: &[String]) -> bool {
        let read = paths
            .iter()
            .filter(|path| *path == PACKAGE_FILE || path.ends_with(".ryo"));
        let mut names = read.map(|path| format!("{prefix}{path}"));
        names.any(|name| self.sources.find(&name).is_some())
    }

    /// Goes down from the application, always to the first dependency that is
    /// left, and takes away each one that leads back to a package above it.
    fn open_circles(&mut self, application: &Outline) {
        #[derive(Clone, Copy, PartialEq)]
        enum State {
            New,
            /// On the way from the application to where the walk is.
            Open,
            Done,
        }
        let mut states = vec![State::New; self.edges.len()];
        // Each package on the way, with the next of its dependencies.
        let mut way = vec![(APPLICATION, 0)];
        states[APPLICATION] = State::Open;
        while let Some((at, next)) = way.last_mut() {
            let (at, nth) = (*at, *next);
            *next += 1;
            let Some(edge) = self.edges[at].get(nth).copied() else {
                states[at] = State::Done;
                way.pop();
                continue;
            };
            let Some(to) = edge else {
                continue;
            };
            match states[to] {
                State::Done => {}
                State::New => {
                    states[to] = State::Open;
                    way.push((to, 0));
                }
                State::Open => {
                    let begin = way.iter().position(|(one, _)| *one == to).unwrap_or(0);
                    let on_it = way[begin..].iter().map(|(one, _)| *one);
                    let circle: Vec<&str> = on_it
                        .chain([to])
                        .map(|one| self.nodes[one - 1].loaded.package.name.as_str())
                        .collect();
                    let outline = self.outline(application, at);
                    let key = key(&outline.dependencies[nth]).unwrap_or(start(outline));
                    let report = circle_closed(&circle, key);
                    self.diagnostics.push(report);
                    self.edges[at][nth] = None;
                }
            }
        }
    }

    /// Puts the packages in their order, and the places of their
    /// dependencies in.
    fn sorted(mut self) -> Graph {
        let mut order: Vec<usize> = (0..self.nodes.len()).collect();
        let name = |at: &usize| &self.nodes[*at].loaded.package.name;
        order.sort_by(|a, b| name(a).cmp(name(b)));
        let mut places = vec![APPLICATION; self.nodes.len() + 1];
        for (nth, at) in order.iter().enumerate() {
            places[at + 1] = nth + 1;
        }
        let placed = |edges: &[Option<usize>]| -> Vec<Option<usize>> {
            edges.iter().map(|to| to.map(|to| places[to])).collect()
        };
        let direct = placed(&self.edges[APPLICATION]);
        for (node, edges) in self.nodes.iter_mut().zip(&self.edges[1..]) {
            let dependencies = node.loaded.package.dependencies.iter_mut();
            for (one, place) in dependencies.zip(placed(edges)) {
                one.package = place;
            }
        }
        self.nodes
            .sort_by(|a, b| a.loaded.package.name.cmp(&b.loaded.package.name));
        Graph {
            nodes: self.nodes,
            direct,
            diagnostics: self.diagnostics,
        }
    }
}

/// The report about a dependency that leads back to where it comes from.
fn circle_closed(circle: &[&str], key: Span) -> Diagnostic {
    /// More names than these help nobody.
    const SHOWN: usize = 8;
    let mut names: Vec<String> = circle.iter().map(|name| format!("`{name}`")).collect();
    if names.len() > SHOWN {
        names.splice(SHOWN / 2..names.len() - SHOWN / 2, ["…".to_owned()]);
    }
    let message = match circle {
        [_, _] => format!("the package {} depends on itself", names[0]),
        _ => format!(
            "packages depend on each other in a circle: {}",
            names.join(", ")
        ),
    };
    Diagnostic::new(codes::DEP0021, key, message)
        .with_hint("move what they share into a package of its own that depends on none of them")
}

/// A package none of whose files were read.
fn nothing() -> PackageFiles {
    let empty = crate::check::MemoryLayer::new();
    load(&empty, &[], "", &mut SourceDb::new()).expect("there is nothing that can go wrong")
}

/// The start of a `ryo.toml`, for what has no place in it.
fn start(outline: &Outline) -> Span {
    Span::empty(outline.file, 0)
}

/// Where the name of a dependency is written.
fn key(one: &config::Dependency) -> Option<Span> {
    one.name.key.or(one.name.span)
}

/// Where the source of a dependency is written.
fn value(one: &config::Dependency) -> Option<Span> {
    match &one.source {
        DependencySource::Path(path) => path.span,
        DependencySource::Git { url, .. } => url.span,
    }
}

/// The source that a dependency names, if it has a form that is taken. `from`
/// is where the package with this `ryo.toml` lies, and `fetched` says whether
/// it comes from outside.
fn judge(
    one: &config::Dependency,
    from: &str,
    fetched: bool,
    key: Span,
) -> Result<Source, Box<Diagnostic>> {
    let at = |value: &Located<String>| value.span.unwrap_or(key);
    let report = |code: Code, value: &Located<String>, message: String, hint: String| {
        Box::new(Diagnostic::new(code, at(value), message).with_hint(hint))
    };
    let from_outside = |value: &Located<String>| {
        let message = "a package that is fetched names a place on this machine".to_owned();
        let hint = "it has to name what it depends on by an address that is fetched as well";
        report(codes::DEP0006, value, message, hint.to_owned())
    };
    match &one.source {
        DependencySource::Path(path) if fetched => Err(from_outside(path)),
        DependencySource::Path(path) => match source::join(from, &path.value) {
            Ok(joined) => Ok(Source::Path(joined)),
            Err(BadPath::Form(why)) => {
                let message = format!("the path of a dependency {why}");
                let hint = "write a path from the directory of this `ryo.toml`, with `/` between \
                     its parts, such as `../ui`";
                Err(report(codes::DEP0004, path, message, hint.to_owned()))
            }
            Err(BadPath::HoldsTheApplication) => {
                Err(Box::new(holds_the_application().at(at(path))))
            }
        },
        DependencySource::Git { url, pin } => {
            let reach = source::address(&url.value).map_err(|why| {
                // The address is not shown: it may hold a password.
                let message = format!("the address of a dependency {why}");
                report(codes::DEP0001, url, message, source::ADDRESSES.to_owned())
            })?;
            if fetched && reach == Reach::ThisMachine {
                return Err(from_outside(url));
            }
            let pin = match pin {
                GitPin::Rev(rev) => Pin::Rev(rev.value.clone()),
                GitPin::Tag(tag) => {
                    source::tag(&tag.value).map_err(|bad| bad_tag(bad, tag, report))?;
                    Pin::Tag(tag.value.clone())
                }
            };
            Ok(Source::Git {
                address: url.value.clone(),
                pin,
            })
        }
    }
}

fn bad_tag(
    bad: BadTag,
    tag: &Located<String>,
    report: impl Fn(Code, &Located<String>, String, String) -> Box<Diagnostic>,
) -> Box<Diagnostic> {
    match bad {
        BadTag::Form(why) => {
            let message = format!("the tag of a dependency {why}");
            let hint = "name the tag as the repository has it, such as `v1.2.0`; if its name has \
                 another form, write the id of its commit as `rev`";
            report(codes::DEP0002, tag, message, hint.to_owned())
        }
        BadTag::Long => {
            let (long, most) = (tag.value.len(), source::MAX_TAG);
            let message =
                format!("the tag of a dependency has {long} characters, and {most} are the most");
            let hint = "write the id of its commit as `rev`".to_owned();
            report(codes::DEP0003, tag, message, hint)
        }
    }
}

/// A path that leads to the application, or around it.
pub(super) fn holds_the_application() -> Fault {
    let message = "the directory of this dependency holds the application that uses it".to_owned();
    let hint = "a dependency lies beside the application or below it, not around it";
    Fault::new(codes::DEP0005, message, hint)
}

/// The fault that contents which are not taken have, or what is wrong with the
/// disk.
pub(super) fn fault_of(
    error: ContentsError,
    source: &Source,
) -> Result<Fault, (Option<String>, std::io::Error)> {
    let hint = "a package has to be the same on every system: rename the file, or take it out";
    Ok(match error {
        ContentsError::Path { .. } => {
            let message = format!("{source} cannot be a dependency: {error}");
            Fault::new(codes::DEP0014, message, hint)
        }
        ContentsError::Limit(what) => {
            let message = format!("{source} is too large to be a dependency: {what}");
            let hint = "take out what is no part of the package, or divide it";
            Fault::new(codes::DEP0015, message, hint)
        }
        ContentsError::Read { path, error } => return Err((path, error)),
    })
}

/// One package too many.
pub(super) fn no_room(source: &Source) -> Fault {
    let message = format!(
        "{source} is one package too many: an application has {MAX_PACKAGES} at most, itself \
         included"
    );
    Fault::new(codes::DEP0016, message, "depend on fewer packages")
}

/// Contents that are not those of the lock.
pub(super) fn other_contents(
    source: &Source,
    found: super::sha256::Digest,
    locked: super::sha256::Digest,
    hint: impl Into<String>,
) -> Fault {
    let message = format!(
        "the contents of {source} are not those of `{}`: they have the hash `sha256:{found}`, \
         and the file has `sha256:{locked}`",
        super::LOCK_FILE
    );
    Fault::new(codes::DEP0017, message, hint)
}
