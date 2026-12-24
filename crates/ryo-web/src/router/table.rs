//! The trie: how it is made of the plans, and how it is searched.
//!
//! # The trees
//!
//! All nodes are in one array, and there are several trees in it: one of the
//! routes without a host, one of the paths that have an error page, and one
//! for each host. A node stands for the segments on the way to it. It has
//! children under names, which are looked up in [`Names`], and at most one for
//! a parameter and one for a rest.
//!
//! What ends at a node is found by its [`Kind`]: a method, or `ws`. Each node
//! has the set of the kinds that end in the tree under it, so a search for one
//! kind passes by a tree that has none of it.
//!
//! # The search
//!
//! The order of §12.2(7) is that of a walk: under a node first the child with
//! the name, then that of the parameter, then that of the rest, and what is
//! found first is the answer. Where nothing is found the search goes back, and
//! for that it needs no stack: [`Node::next`] says which node comes after all
//! that is under this one, and [`Node::other`] which one comes after the child
//! with the name. So it takes no memory.
//!
//! It comes to each node at most once, whatever the path is. For put the nodes
//! of a tree in one row: a node before all that is under it, and there first
//! what is under its names, then the parameter with all under it, then the
//! rest. A search leaves a node in one of three ways: to a child under a name;
//! to `other`, the first node after those under its names; to `next`, the first
//! node after all that is under it. Each of them leads to a place further on in
//! the row, and from a node that was found a search goes on at its `next`. So
//! none comes to a node again. That the links do lead there is up to
//! `Builder::finish`, and a test goes over them in tables of all shapes.

use std::collections::BTreeMap;
use std::fmt;

use ryo_codec::text::segment::{SegmentError, decode};
use ryo_http::api::Method;
use ryo_plan::common::{Place, Setting, Verb};
use ryo_plan::id::{ErrorPageId, LetId, PlanId, RouteId, SocketId};
use ryo_plan::route::{Endpoint, Segment};
use ryo_plan::{Plan, Plans};

use super::host::without_port;
use super::names::{HOSTS, Name, Names, hash, hash_host};
use super::path::{Mark, Path, decode_all, read};
use super::{Allow, BuildError, Captures, Found, Target};

/// What can end at a node. The first five are the verbs in the order of the
/// header `Allow`.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Kind {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Socket,
    ErrorPage,
}

const KINDS: usize = 7;

/// The kinds that a request can find, as bits.
const ROUTES: u8 = VERBS | Kind::Socket.bit();
const VERBS: u8 = Kind::Socket.bit() - 1;

impl Kind {
    const fn bit(self) -> u8 {
        1 << self as u8
    }

    fn of_verb(verb: Verb) -> Kind {
        match verb {
            Verb::Get => Kind::Get,
            Verb::Post => Kind::Post,
            Verb::Put => Kind::Put,
            Verb::Patch => Kind::Patch,
            Verb::Delete => Kind::Delete,
        }
    }

    /// The kinds that a request asks for, one after the other.
    fn asked_by(target: &Target<'_>) -> impl Iterator<Item = Kind> {
        let socket = target.upgrade.then_some(Kind::Socket);
        socket.into_iter().chain(Kind::of_method(target.method))
    }

    /// The routes that a request with this method asks for (§12.13(1)).
    fn of_method(method: Method) -> Option<Kind> {
        match method {
            Method::Get | Method::Head => Some(Kind::Get),
            Method::Post => Some(Kind::Post),
            Method::Put => Some(Kind::Put),
            Method::Patch => Some(Kind::Patch),
            Method::Delete => Some(Kind::Delete),
            _ => None,
        }
    }
}

/// Stands for a node that is not there. A node takes a segment of a plan, so
/// there would have to be 100 GB of plans for one with this number.
const NONE: u32 = u32::MAX;

/// The tree of the routes without a host.
const ANY_HOST: u32 = 0;
/// The tree of the paths with an error page.
const ERROR_PAGES: u32 = 1;

struct Node {
    /// Which kinds end here.
    here: u8,
    /// Which kinds end here or in the tree below.
    below: u8,
    /// It takes the rest of the path, and nothing is below it.
    is_rest: bool,
    /// There are children under names.
    has_names: bool,
    /// How many segments there are on the way to it, itself included.
    depth: u32,
    /// Where the search goes on if no child under a name has what is wanted:
    /// at the child of the parameter, else at that of the rest, else at
    /// `next`.
    other: u32,
    /// Where it goes on after all that is below.
    next: u32,
    /// What ends here, by [`Kind`]: a place in [`Table::ends`], or the number
    /// of the plan of an error page.
    ends: [u32; KINDS],
}

/// A route, as the table knows it.
#[derive(Clone, Copy)]
struct End {
    plan: u32,
    /// Its part of [`Table::captures`].
    first: usize,
    count: usize,
}

/// A parameter of a pattern.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) struct Capture {
    /// The segment that it faces.
    pub segment: usize,
    /// The input whose value it is.
    pub input: u32,
    /// Whether it takes all segments from there on.
    pub is_rest: bool,
}

/// All routes of an image, to find the one for a request.
///
/// It is made once, when the values of the program's top-level `let`s are
/// there, and never changes. It borrows nothing and can be shared by threads.
///
/// See the [module](super) for what it answers, and for what it costs.
pub struct Table {
    nodes: Box<[Node]>,
    names: Names,
    ends: Box<[End]>,
    captures: Box<[Capture]>,
    has_hosts: bool,
    /// The most segments that a pattern has up to its last literal: no other
    /// segment of a path is ever looked up.
    deepest: usize,
}

/// For how many segments there are marks in every search.
const NEAR: usize = 32;
/// For how many there are if a pattern has more than that and the path too. If
/// both have more than this, the marks move with the search.
const FAR: usize = 1024;

impl Table {
    /// Makes the table of the routes, the socket routes and the error pages
    /// among `plans`. A host whose value is that of a `let` is asked of `text`,
    /// which gives `None` if it has none.
    ///
    /// # Errors
    ///
    /// The first plan in the order of the plans that cannot be served as it
    /// says. If several things are wrong with one plan, its path is looked at
    /// first, from the left, then its host, and then whether it is a duplicate.
    pub fn build(
        plans: &Plans,
        mut text: impl FnMut(LetId) -> Option<Box<str>>,
    ) -> Result<Table, BuildError> {
        let mut builder = Builder::new();
        for (id, plan) in plans.iter() {
            match plan {
                Plan::Route(p) => {
                    let kind = Kind::of_verb(p.verb);
                    builder.route(kind, id, &p.endpoint, &p.place, &mut text)?;
                }
                Plan::Socket(p) => {
                    builder.route(Kind::Socket, id, &p.endpoint, &p.place, &mut text)?;
                }
                Plan::ErrorPage(p) => builder.error_page(id, &p.path, &p.place)?,
                _ => {}
            }
        }
        Ok(builder.finish())
    }

    /// The answer to a request: the route that serves it, or what is said
    /// instead. It gives one for any text, and never panics.
    pub fn find<'t, 'r>(&'t self, target: &Target<'r>) -> Found<'t, 'r> {
        // More segments than half of its bytes a path has only if some are
        // empty, and then it matches nothing.
        if self.deepest.min(target.path.len() / 2) <= NEAR {
            self.answer(target, &mut [const { Mark::unset() }; NEAR + 1])
        } else {
            self.answer_far(target)
        }
    }

    /// Of its own, so that only those who need it have a frame of this size.
    #[cold]
    #[inline(never)]
    fn answer_far<'t, 'r>(&'t self, target: &Target<'r>) -> Found<'t, 'r> {
        self.answer(target, &mut [const { Mark::unset() }; FAR + 1])
    }

    fn answer<'t, 'r>(&'t self, target: &Target<'r>, marks: &mut [Mark]) -> Found<'t, 'r> {
        if !target.path.starts_with('/') {
            return Found::NotFound;
        }
        // From here on without the slash at the end, if that is not all.
        let (path, has_slash) = match target.path.strip_suffix('/') {
            Some("") | None => (target.path, false),
            Some(path) => (path, true),
        };
        let mut facts = read(path, marks);
        let decoded;
        let mut path = if facts.is_coded {
            decoded = match decode_all(path) {
                Ok(decoded) => decoded,
                Err(SegmentError::BadRequest) => return Found::BadRequest,
                Err(SegmentError::NotFound) => return Found::NotFound,
            };
            facts = read(&decoded, marks);
            Path::new(&decoded, marks, facts.count)
        } else {
            Path::new(path, marks, facts.count)
        };
        // No part of a pattern takes such a segment. It is asked before the
        // slash: a client takes the dots out of a `Location` by itself, and
        // would come to another path than the one that was looked up.
        if facts.has_empty || facts.has_dots {
            return Found::NotFound;
        }
        let host = self.host(target.host);
        if has_slash {
            // As they were received, the path and the query go back.
            return match self.best(target, host, &mut path) {
                Some(_) => Found::Redirect(location(target)),
                None => Found::NotFound,
            };
        }
        if let Some((kind, end)) = self.best(target, host, &mut path) {
            let captures = Captures {
                list: self
                    .captures
                    .get(end.first..end.first + end.count)
                    .unwrap_or_default(),
                path: target.path,
            };
            return match kind {
                Kind::Socket => Found::Socket(SocketId(end.plan), captures),
                _ => Found::Route(RouteId(end.plan), captures),
            };
        }
        self.otherwise(target, host, &mut path)
    }

    /// The answer if no route for the request matches.
    #[inline(never)]
    fn otherwise<'r>(
        &self,
        target: &Target<'_>,
        host: Option<u32>,
        path: &mut Path<'_>,
    ) -> Found<'static, 'r> {
        let asked = Kind::asked_by(target).fold(0, |asked, kind| asked | kind.bit());
        let others = ROUTES & !asked;
        let hosted = host.map_or(0, |tree| self.all(tree, others, path));
        let kinds = hosted | self.all(ANY_HOST, others, path);
        let allow = Allow(kinds & VERBS);
        if kinds == 0 {
            Found::NotFound
        } else if target.method == Method::Options {
            Found::Options(allow)
        } else if kinds & VERBS != 0 {
            Found::MethodNotAllowed(allow)
        } else {
            Found::UpgradeRequired
        }
    }

    /// The most specific of the routes for a request that match.
    #[inline]
    fn best(
        &self,
        target: &Target<'_>,
        host: Option<u32>,
        path: &mut Path<'_>,
    ) -> Option<(Kind, End)> {
        for kind in Kind::asked_by(target) {
            for tree in [host, Some(ANY_HOST)].into_iter().flatten() {
                if let Some(node) = self.search(tree, kind.bit(), path) {
                    let end = self.ends.get(node.ends[kind as usize] as usize)?;
                    return Some((kind, *end));
                }
            }
        }
        None
    }

    /// Which of the kinds `wanted` the routes in a tree have that match.
    fn all(&self, tree: u32, wanted: u8, path: &mut Path<'_>) -> u8 {
        let mut kinds = 0;
        let mut from = tree;
        while let Some(node) = self.search(from, wanted & !kinds, path) {
            kinds |= node.here & wanted;
            from = node.next;
        }
        kinds
    }

    /// The first node at which one of the kinds `wanted` ends and the path
    /// too, from the node `at` on.
    ///
    /// The segments on the way to a node that it comes to are those with which
    /// the path begins: going to a child, to `other` and to `next` keeps that.
    #[inline]
    fn search(&self, mut at: u32, wanted: u8, path: &mut Path<'_>) -> Option<&Node> {
        loop {
            let node = self.nodes.get(at as usize)?;
            #[cfg(test)]
            visits::count();
            if node.below & wanted == 0 {
                at = node.next;
            } else if node.is_rest || node.depth as usize == path.count {
                if node.here & wanted != 0 {
                    return Some(node);
                }
                at = node.next;
            } else {
                at = match self.child(at, node, path) {
                    Some(child) => child,
                    None => node.other,
                };
            }
        }
    }

    /// The child of a node under the name that comes next in the path.
    #[inline]
    fn child(&self, at: u32, node: &Node, path: &mut Path<'_>) -> Option<u32> {
        if !node.has_names {
            return None;
        }
        let segment = path.segment(node.depth as usize)?;
        let is = |place: usize, name: &[u8]| segment.is(place, name);
        self.names.get(at, segment.hash, is)
    }

    /// The tree of a host, if a route names it. Neither the case of its
    /// letters nor a port makes a difference (§12.2(7)). *Interim:* a dot at
    /// the end does.
    #[inline]
    fn host(&self, host: &str) -> Option<u32> {
        if !self.has_hosts {
            return None;
        }
        let host = without_port(host);
        let is = |_, name: &[u8]| name.eq_ignore_ascii_case(host.as_bytes());
        self.names.get(HOSTS, hash_host(host), is)
    }

    /// The page for a failure that comes before there is a route (§13.6(4)): of
    /// the plans of error pages with whose path the target starts, compared
    /// segment by segment, the first one. `target` is a path as it was received;
    /// a query may follow, and plays no part. It gives an answer for any text.
    ///
    /// *Interim:* where decoding fails the comparison stops, and what was equal
    /// up to there counts; an escaped separator is such a place too. The host is
    /// not asked for, so a group for one host has its page for all of them. A
    /// text that does not begin with `/` has only a page without a path.
    pub fn error_page(&self, target: &str) -> Option<ErrorPageId> {
        let path = target.split('?').next().unwrap_or_default();
        // The plans have the outermost group first, so of all pages on the
        // way the one with the lowest number is it.
        let page = |at: u32| self.nodes[at as usize].ends[Kind::ErrorPage as usize];
        let mut at = ERROR_PAGES;
        let mut first = page(at);
        let segments = path.strip_prefix('/').filter(|rest| !rest.is_empty());
        for raw in segments.into_iter().flat_map(|rest| rest.split('/')) {
            let Ok(segment) = decode(raw) else { break };
            let segment = segment.as_bytes();
            let hash = hash(segment, 0, segment.len());
            match self.names.get(at, hash, |_, name| name == segment) {
                Some(child) => at = child,
                None => break,
            }
            first = first.min(page(at));
        }
        (first != NONE).then_some(ErrorPageId(first))
    }
}

/// The path without the slash at its end, and the query, as they came.
///
/// Only a control character that came without an escape gets one here. A tab
/// and the end of a line may stand in a segment (§12.2(4)), but whoever reads
/// an address leaves them out: of `/`, a tab and `/evil.test` they make the
/// address of another host. In a header the end of a line would end it, too.
/// With an escape each of them is the same text for [`Table::find`].
#[cold]
fn location(target: &Target<'_>) -> String {
    let path = target.path.strip_suffix('/').unwrap_or(target.path);
    let mut location = match target.query {
        Some(query) => format!("{path}?{query}"),
        None => path.into(),
    };
    if location.bytes().any(|b| b.is_ascii_control()) {
        let mut escaped = String::with_capacity(location.len() + 16);
        for c in location.chars() {
            match c.is_ascii_control() {
                true => escaped.push_str(&format!("%{:02X}", u32::from(c))),
                false => escaped.push(c),
            }
        }
        location = escaped;
    }
    location
}

impl fmt::Debug for Table {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Table")
            .field("routes", &self.ends.len())
            .field("nodes", &self.nodes.len())
            .finish_non_exhaustive()
    }
}

// ── building ─────────────────────────────────────────────────────────────────

/// How a node hangs on its parent.
#[derive(Clone, Copy)]
enum Hangs {
    Root,
    Name,
    Param,
    Rest,
}

/// A node while the trees grow.
struct Growing {
    hangs: Hangs,
    parent: u32,
    param: u32,
    rest: u32,
    node: Node,
}

struct Builder<'p> {
    nodes: Vec<Growing>,
    /// The children under names, by the parent and the name.
    names: BTreeMap<(u32, &'p str), u32>,
    /// The tree of each host.
    hosts: BTreeMap<String, u32>,
    ends: Vec<End>,
    /// Where each of the `ends` is declared.
    places: Vec<&'p Place>,
    captures: Vec<Capture>,
}

impl<'p> Builder<'p> {
    fn new() -> Builder<'p> {
        let mut builder = Builder {
            nodes: Vec::new(),
            names: BTreeMap::new(),
            hosts: BTreeMap::new(),
            ends: Vec::new(),
            places: Vec::new(),
            captures: Vec::new(),
        };
        // The numbers of these two are ANY_HOST and ERROR_PAGES.
        builder.node(Hangs::Root, NONE);
        builder.node(Hangs::Root, NONE);
        builder
    }

    fn node(&mut self, hangs: Hangs, parent: u32) -> u32 {
        let id = self.nodes.len() as u32;
        let above = self.nodes.get(parent as usize).map_or(0, |p| p.node.depth);
        self.nodes.push(Growing {
            hangs,
            parent,
            param: NONE,
            rest: NONE,
            node: Node {
                here: 0,
                below: 0,
                is_rest: matches!(hangs, Hangs::Rest),
                has_names: false,
                depth: match hangs {
                    Hangs::Root => 0,
                    _ => above + 1,
                },
                other: NONE,
                next: NONE,
                ends: [NONE; KINDS],
            },
        });
        id
    }

    fn name(&mut self, parent: u32, name: &'p str) -> u32 {
        if let Some(child) = self.names.get(&(parent, name)) {
            return *child;
        }
        let child = self.node(Hangs::Name, parent);
        self.names.insert((parent, name), child);
        self.nodes[parent as usize].node.has_names = true;
        child
    }

    fn param(&mut self, parent: u32) -> u32 {
        if self.nodes[parent as usize].param == NONE {
            self.nodes[parent as usize].param = self.node(Hangs::Param, parent);
        }
        self.nodes[parent as usize].param
    }

    fn rest(&mut self, parent: u32) -> u32 {
        if self.nodes[parent as usize].rest == NONE {
            self.nodes[parent as usize].rest = self.node(Hangs::Rest, parent);
        }
        self.nodes[parent as usize].rest
    }

    /// Lets something end at a node.
    fn end(&mut self, at: u32, kind: Kind, end: u32) {
        let node = &mut self.nodes[at as usize].node;
        node.ends[kind as usize] = end;
        node.here |= kind.bit();
        let mut at = at;
        while let Some(growing) = self.nodes.get_mut(at as usize) {
            growing.node.below |= kind.bit();
            at = growing.parent;
        }
    }

    fn route(
        &mut self,
        kind: Kind,
        id: PlanId,
        endpoint: &'p Endpoint,
        place: &'p Place,
        text: &mut impl FnMut(LetId) -> Option<Box<str>>,
    ) -> Result<(), BuildError> {
        for (n, segment) in endpoint.path.iter().enumerate() {
            match segment {
                Segment::Literal(name) if name.is_empty() => {
                    return Err(BuildError::EmptyLiteral(place.clone()));
                }
                Segment::Rest(_) if n + 1 != endpoint.path.len() => {
                    return Err(BuildError::RestNotLast(place.clone()));
                }
                _ => {}
            }
        }
        let host = match &endpoint.host {
            None => None,
            Some(Setting::Known(host)) => Some(host.clone()),
            Some(Setting::Startup(id)) => {
                let host = text(*id);
                Some(host.ok_or_else(|| BuildError::Host(place.clone()))?)
            }
        };
        let mut at = match host {
            None => ANY_HOST,
            Some(host) => {
                let host = without_port(&host).to_ascii_lowercase();
                if host.is_empty() {
                    return Err(BuildError::Host(place.clone()));
                }
                match self.hosts.get(&host) {
                    Some(tree) => *tree,
                    None => {
                        let tree = self.node(Hangs::Root, NONE);
                        self.hosts.insert(host, tree);
                        tree
                    }
                }
            }
        };
        let first = self.captures.len();
        for (n, segment) in endpoint.path.iter().enumerate() {
            let (input, is_rest) = match segment {
                Segment::Literal(name) => {
                    at = self.name(at, name);
                    continue;
                }
                Segment::Param(input) => (*input, false),
                Segment::Rest(input) => (*input, true),
            };
            at = if is_rest {
                self.rest(at)
            } else {
                self.param(at)
            };
            self.captures.push(Capture {
                segment: n,
                input,
                is_rest,
            });
        }
        let earlier = self.nodes[at as usize].node.ends[kind as usize];
        if let Some(first) = self.places.get(earlier as usize) {
            return Err(BuildError::Duplicate {
                first: (*first).clone(),
                second: place.clone(),
            });
        }
        self.end(at, kind, self.ends.len() as u32);
        self.places.push(place);
        self.ends.push(End {
            plan: id.0,
            first,
            count: self.captures.len() - first,
        });
        Ok(())
    }

    fn error_page(
        &mut self,
        id: PlanId,
        path: &'p [Box<str>],
        place: &Place,
    ) -> Result<(), BuildError> {
        let mut at = ERROR_PAGES;
        for name in path {
            if name.is_empty() {
                return Err(BuildError::EmptyLiteral(place.clone()));
            }
            at = self.name(at, name);
        }
        // Of two groups with one path the first in the order of the plans is
        // the outer one.
        if self.nodes[at as usize].node.here == 0 {
            self.end(at, Kind::ErrorPage, id.0);
        }
        Ok(())
    }

    fn finish(mut self) -> Table {
        // A parent comes before its children, so what is needed of it is there.
        for n in 0..self.nodes.len() {
            let growing = &self.nodes[n];
            let parent = self.nodes.get(growing.parent as usize);
            let next = match (growing.hangs, parent) {
                (Hangs::Name, Some(parent)) => parent.node.other,
                (Hangs::Param, Some(parent)) if parent.rest != NONE => parent.rest,
                (Hangs::Param | Hangs::Rest, Some(parent)) => parent.node.next,
                _ => NONE,
            };
            let growing = &mut self.nodes[n];
            growing.node.next = next;
            growing.node.other = [growing.param, growing.rest]
                .into_iter()
                .find(|child| *child != NONE)
                .unwrap_or(next);
        }
        let hosts = self.hosts.iter().map(|(host, tree)| Name {
            parent: HOSTS,
            text: host,
            hash: hash_host(host),
            child: *tree,
        });
        let names = self.names.iter().map(|((parent, name), child)| Name {
            parent: *parent,
            text: name,
            hash: hash(name.as_bytes(), 0, name.len()),
            child: *child,
        });
        let looked_up = |n: &&Growing| n.node.has_names && n.node.below & ROUTES != 0;
        let deepest = self.nodes.iter().filter(looked_up).map(|n| n.node.depth);
        Table {
            names: Names::new(&hosts.chain(names).collect::<Vec<_>>()),
            has_hosts: !self.hosts.is_empty(),
            deepest: deepest.max().map_or(0, |depth| depth as usize + 1),
            nodes: self.nodes.into_iter().map(|n| n.node).collect(),
            ends: self.ends.into(),
            captures: self.captures.into(),
        }
    }
}

#[cfg(test)]
impl Table {
    pub(super) fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// All steps that a search could take from one node to another.
    pub(super) fn steps(&self) -> Vec<(u32, u32)> {
        let links = (0..).zip(&self.nodes);
        let links = links.flat_map(|(at, node)| [(at, node.other), (at, node.next)]);
        let links = links.chain(self.names.children());
        links
            .filter(|(from, to)| *from != HOSTS && *to != NONE)
            .collect()
    }

    /// The most slots that a look for a name goes over.
    pub(super) fn longest_look(&self) -> usize {
        self.names.longest_run() + 1
    }
}

/// Counts how often a search comes to a node, and how many bytes of the path it
/// looks at again, for the tests of the bounds.
#[cfg(test)]
pub(super) mod visits {
    use std::cell::Cell;

    thread_local!(static VISITS: Cell<usize> = const { Cell::new(0) });
    thread_local!(static BYTES: Cell<usize> = const { Cell::new(0) });
    thread_local!(static MOVES: Cell<usize> = const { Cell::new(0) });

    pub fn count() {
        VISITS.set(VISITS.get() + 1);
    }

    /// The visits since this was asked last, in this thread.
    pub fn take() -> usize {
        VISITS.replace(0)
    }

    pub fn read(bytes: usize) {
        BYTES.set(BYTES.get() + bytes);
    }

    /// The bytes since this was asked last, in this thread.
    pub fn take_bytes() -> usize {
        BYTES.replace(0)
    }

    /// The marks moved, for which so many bytes were read.
    pub fn moved(bytes: usize) {
        MOVES.set(MOVES.get() + 1);
        read(bytes);
    }

    /// How often they did since this was asked last, in this thread.
    pub fn take_moves() -> usize {
        MOVES.replace(0)
    }
}
