//! The check of headers, and the merging of groups into their routes.
//!
//! One pass goes over the definitions, in which a group stands before all that
//! is in it. A group is judged once, where it is met, and leaves behind what it
//! hands on; a route then walks up the groups around it. Nothing goes down into
//! members, so no depth is too large. What a type or a table says is worked out
//! once for all routes ([`Inputs`], [`OfPaths`]), and a chain of refinements is
//! one step ([`params::short`]), so a route does not pay for the cases of an
//! enum, the columns of a table or the links of a chain in its header. Nor does
//! it read the host again that a group says: each host has a number.
//!
//! What a route costs is its header and what it gets. Its header has the
//! parameters of its handler, so a function with n of them behind n routes costs
//! the square of n, here and in the program that is checked. What it gets are
//! its groups, their guards and options, and the segments of its full path with
//! their texts. **That is a product**, in time and in memory, for each route has
//! a copy of its own of what all groups around it say, and [`Routes`] keeps it.
//! A path has [`MAX_SEGMENTS`] at most, so 2,000 routes in a group with a long one
//! keep half a million segments. Without that limit a group with a path of 2,000
//! around as many routes, which is 43 KB of source, kept 192 MB. Groups, guards
//! and `use` are products in the same way, and nothing limits them, but they have
//! 4 to 12 bytes for each. **Nothing limits the texts of the segments either**: one
//! word of 96,000 letters in the path of a group counts with all its bytes for each
//! route, here and in the printed paths of the definitions, which the resolution
//! of names has made before. A program that somebody writes by hand is far from
//! this: 2,000 routes with full paths of ten segments have 20,000 of them, which
//! are about 1 MB.
//!
//! Not chosen: to keep the full path, the guards and the options of each group
//! merged with those around it. Groups without routes, one in the other, would
//! then cost the square of their number.

use super::inputs::Inputs;
use super::params::{self, OfPaths, Role, is_socket, is_text};
use super::report::{self, Place, WayOut};
use super::values::{self, Host, Switch, switch};
use super::{InForce, MAX_SEGMENTS, Route, RouteOption, Routes, Segment, flag, is_safe, shown};
use crate::hir::{
    self, Def, DefKind, GroupDecl, GroupMember, LocalOrigin, OptionDecl, Parent, Program,
    RouteDecl, RouteParam, Target, Verb,
};
use crate::ty::{DefId, Id, IdMap, SiteId, Ty, Types};
use rustc_hash::FxHashMap;
use ryo_base::{Diagnostic, Span, Symbol};
use std::borrow::Cow;
use std::hash::{Hash, Hasher};

/// Checks all headers.
pub(super) fn check(program: &Program) -> (Routes, Vec<Diagnostic>) {
    let mut check = Check {
        program,
        of_body: Inputs::new(&program.types, true),
        of_query: Inputs::new(&program.types, false),
        of_paths: OfPaths::default(),
        groups: IdMap::new(),
        routes: Vec::new(),
        host_numbers: FxHashMap::default(),
        matched: Vec::new(),
        reports: Vec::new(),
        current: DefId::new(0),
    };
    for (id, def) in program.defs().iter() {
        check.current = id;
        match &def.kind {
            DefKind::Group(group) => check.group(id, def, group),
            DefKind::Route(route) => check.route(id, def, route),
            _ => {}
        }
    }
    let Check {
        routes,
        matched,
        mut reports,
        ..
    } = check;
    same_requests(&routes, &matched, &mut reports);
    // Those that begin at one place stay as they were found.
    reports.sort_by_key(|(def, report)| (*def, report.span().start()));
    let reports = reports.into_iter().map(|(_, report)| report);
    (Routes::new(routes), reports.collect())
}

/// Reports each route that has everything a request is matched by in common
/// with one before it (§12.2(8)).
fn same_requests(routes: &[Route], matched: &[Matched], reports: &mut Vec<(DefId, Diagnostic)>) {
    let mut first: FxHashMap<(Verb, Option<u32>, Pattern<'_>), Span> = FxHashMap::default();
    for (route, &Matched { host, is_cut }) in routes.iter().zip(matched) {
        if is_cut {
            continue;
        }
        let key = (route.verb, host, Pattern(&route.path));
        if let Some(&first) = first.get(&key) {
            let is_name = |segment: &Segment| !matches!(segment, Segment::Literal(_));
            let has_names = route.path.iter().any(is_name);
            let report = report::same_route(route.span, first, has_names);
            reports.push((route.def, report));
        } else {
            first.insert(key, route.span);
        }
    }
}

/// What a request is matched by, beside what a [`Route`] says.
#[derive(Clone, Copy)]
struct Matched {
    /// The number of its host, if it has one.
    host: Option<u32>,
    /// Whether its path is longer than what is kept of it.
    is_cut: bool,
}

/// A path without the names in it.
#[derive(Clone, Copy)]
struct Pattern<'r>(&'r [Segment]);

impl Pattern<'_> {
    /// The text of a segment, or which kind of hole it is.
    const fn part(segment: &Segment) -> Result<&str, bool> {
        match segment {
            Segment::Literal(text) => Ok(text),
            Segment::Param(_) => Err(false),
            Segment::Rest(_) => Err(true),
        }
    }
}

impl PartialEq for Pattern<'_> {
    fn eq(&self, other: &Self) -> bool {
        let own = self.0.iter().map(Pattern::part);
        own.eq(other.0.iter().map(Pattern::part))
    }
}

impl Eq for Pattern<'_> {}

impl Hash for Pattern<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.len().hash(state);
        for segment in self.0 {
            Pattern::part(segment).hash(state);
        }
    }
}

/// An option that is written at a group or a route, once it is judged.
struct Said {
    option: RouteOption,
    site: SiteId,
    /// Whether it is right. One that is refused holds nowhere, and neither
    /// does the one further out that it would replace. The same goes for one
    /// that is not judged because of another mistake.
    holds: bool,
    /// The number of what a `host` says.
    host: Option<u32>,
}

/// What a group hands on to its routes.
struct Group {
    path: Vec<Segment>,
    /// How many segments the paths of the groups up to this one have, and whether
    /// they had more.
    length: usize,
    is_cut: bool,
    guards: Vec<SiteId>,
    options: Vec<Said>,
}

/// Who says an option.
#[derive(Clone, Copy)]
enum Owner<'r> {
    Group,
    Route(&'r Facts<'r>),
}

/// What the rules ask of a route, beside its parameters one by one.
struct Facts<'r> {
    route: &'r RouteDecl,
    roles: Vec<Role>,
    is_safe: bool,
    /// Whether it is a `get` whose own `safe` is not a word. That has its
    /// report, here or from others, and nobody knows whether the route is
    /// safe: what depends on it is not said.
    is_safety_open: bool,
    /// Whether its parameters are known: those of a handler that is none are
    /// not.
    has_params: bool,
    /// Whether the type of a parameter was reported. It may have been anything.
    has_open_param: bool,
    /// Whether a parameter has the type of a record, even if something else is
    /// wrong with it: the path names it, or an earlier one has its name.
    has_record_type: bool,
    /// The role of the record that is read, if there is one.
    record: Option<Role>,
    has_json: bool,
}

impl Facts<'_> {
    /// Whether it runs in a transaction that can write, if nothing else is
    /// said (§12.9).
    fn is_unsafe(&self) -> bool {
        !self.is_safe && self.route.verb != Verb::Ws
    }

    /// Whether the route has the option if it says so itself (the last column
    /// of §12.8). A type or a handler that is not known may hide a record.
    fn has(&self, option: RouteOption) -> bool {
        match option {
            RouteOption::Safe | RouteOption::Cache => self.route.verb == Verb::Get,
            RouteOption::Transaction | RouteOption::Isolation | RouteOption::Idempotent => {
                self.is_unsafe()
            }
            RouteOption::Invalid => {
                self.record.is_some() || self.has_open_param || !self.has_params
            }
            _ => true,
        }
    }

    /// Whether it may lack the option only for a mistake that has its report.
    /// The option is no second one then, and is not in force either.
    fn is_excused(&self, option: RouteOption) -> bool {
        match option {
            RouteOption::Transaction | RouteOption::Isolation | RouteOption::Idempotent => {
                self.is_safety_open
            }
            RouteOption::Invalid => self.has_record_type,
            _ => false,
        }
    }

    /// The route in the words of a report.
    fn words(&self) -> String {
        let verb = verb_name(self.route.verb);
        match self.route.verb == Verb::Get && self.is_safe {
            true => format!("a safe `{verb}`"),
            false => format!("a `{verb}`"),
        }
    }
}

const fn verb_name(verb: Verb) -> &'static str {
    match verb {
        Verb::Get => "get",
        Verb::Post => "post",
        Verb::Put => "put",
        Verb::Patch => "patch",
        Verb::Delete => "delete",
        Verb::Ws => "ws",
    }
}

struct Check<'p> {
    program: &'p Program,
    /// What can be in a record from a body, and what elsewhere.
    of_body: Inputs<'p>,
    of_query: Inputs<'p>,
    of_paths: OfPaths,
    groups: IdMap<DefId, Group>,
    routes: Vec<Route>,
    /// A number for each host that is said: a group can say a long one, and
    /// each of its routes is compared by it.
    host_numbers: FxHashMap<Host, u32>,
    /// For each route.
    matched: Vec<Matched>,
    reports: Vec<(DefId, Diagnostic)>,
    /// Whose header is looked at.
    current: DefId,
}

impl<'p> Check<'p> {
    fn report(&mut self, report: Diagnostic) {
        self.reports.push((self.current, report));
    }

    fn text(&self, name: Symbol) -> &'p str {
        self.program.types.text(name)
    }

    /// A name, for a message.
    fn named(&self, name: Symbol) -> Cow<'p, str> {
        shown::name(self.text(name))
    }

    /// A type, for a message.
    fn shown(&self, ty: Ty) -> Cow<'static, str> {
        shown::ty(&self.program.types, ty)
    }

    // ── Groups ─────────────────────────────────────────────────────────────

    /// How many segments a path can have in this place, and whether one around it
    /// is too long already. That has its report.
    fn room(&self, def: &Def) -> (usize, bool) {
        let group = match def.parent {
            Parent::Def(group) => self.groups.get(group),
            _ => None,
        };
        group.map_or((MAX_SEGMENTS, false), |group| {
            (MAX_SEGMENTS - group.length, group.is_cut)
        })
    }

    /// Reports the first segment for which there is no room. Whether there is one.
    fn too_long(&mut self, segments: &[hir::Segment], room: usize, what: &str) -> bool {
        let first = segments.get(room);
        if let Some(first) = first {
            let at = match first {
                hir::Segment::Literal { span, .. } => *span,
                hir::Segment::Param { name, .. } | hir::Segment::Rest(name) => name.span,
            };
            self.report(report::too_many_segments(at, what));
        }
        first.is_some()
    }

    fn group(&mut self, id: DefId, def: &Def, group: &GroupDecl) {
        let (room, is_cut) = self.room(def);
        let segments = group.path.as_ref().map_or(&[][..], |path| &path.segments);
        let is_cut = is_cut || self.too_long(segments, room, "group");
        let path = segments.iter().take(room).map(|segment| {
            let (name, own) = match segment {
                hir::Segment::Literal { text, .. } => return Segment::Literal(text.clone()),
                hir::Segment::Param { name, .. } => (name, Segment::Param(None)),
                hir::Segment::Rest(name) => (name, Segment::Rest(None)),
            };
            let text = self.named(name.symbol);
            self.report(report::group_param(name.span, &text));
            own
        });
        let path: Vec<Segment> = path.collect();
        let options = self.options(&group.options, Owner::Group);
        let guards = group.members.iter().filter_map(|member| match member {
            GroupMember::Guard(site) => Some(*site),
            GroupMember::Def(_) => None,
        });
        let guards = guards.collect();
        let group = Group {
            length: MAX_SEGMENTS - room + path.len(),
            is_cut,
            path,
            guards,
            options,
        };
        self.groups.insert(id, group);
    }

    // ── Routes ─────────────────────────────────────────────────────────────

    fn route(&mut self, id: DefId, def: &Def, route: &RouteDecl) {
        let facts = self.facts(route);
        let (room, is_cut) = self.room(def);
        let is_cut = is_cut || self.too_long(&route.path.segments, room, "route");
        let own_path = self.path(&facts, room);
        let own_options = self.options(&route.options, Owner::Route(&facts));

        let mut groups = Vec::new();
        let mut around = def.parent;
        while let Parent::Def(group) = around {
            groups.push(group);
            around = self.program.def(group).parent;
        }
        groups.reverse();
        let known = |&group: &DefId| Some((group, self.groups.get(group)?));
        let outer: Vec<(DefId, &Group)> = groups.iter().filter_map(known).collect();

        let mut path: Vec<Segment> = Vec::new();
        path.extend(outer.iter().flat_map(|(_, group)| &group.path).cloned());
        path.extend(own_path);
        // Something follows, and nothing is known of it.
        path.extend(is_cut.then_some(Segment::Rest(None)));
        let guards = outer.iter().flat_map(|(_, group)| &group.guards).copied();
        let guards = guards.collect();

        // From the inside out: what is said further in wins.
        let mut options: Vec<InForce> = Vec::new();
        let mut host = None;
        let mut decided = [false; COUNT];
        let own = [(id, &own_options, false)];
        let levels = outer.iter().rev();
        let levels = levels.map(|&(of, group)| (of, &group.options, true));
        for (of, said, is_outer) in own.into_iter().chain(levels) {
            for one in said {
                let option = one.option;
                if is_outer && !option.reaches(route.verb, facts.is_safe) {
                    continue;
                }
                let before = &mut decided[option as usize];
                if option != RouteOption::Use && std::mem::replace(before, true) {
                    continue;
                }
                host = host.or(one.host);
                if one.holds {
                    let site = one.site;
                    options.push(InForce { option, site, of });
                }
            }
        }
        options.reverse();
        options.sort_by_key(|one| one.option);
        let said = |option| {
            let mut all = options.iter().filter(|one| one.option == option);
            all.next().map(|one| one.site)
        };
        let is_on = |option| said(option).and_then(|site| flag(self.program, site)) == Some(true);
        let transaction = said(RouteOption::Transaction).map(|site| switch(self.program, site));
        let has_transaction =
            route.verb == Verb::Ws || facts.is_unsafe() && transaction != Some(Switch::Word(false));

        let span = route.path.span;
        let merged = Route {
            def: id,
            verb: route.verb,
            is_public: is_on(RouteOption::Public),
            is_safe: facts.is_safe,
            has_transaction,
            is_idempotent: is_on(RouteOption::Idempotent),
            path,
            span,
            groups,
            guards,
            options,
        };
        if merged.path.len() > 1
            && matches!(&merged.path[0], Segment::Literal(text) if **text == *"assets")
        {
            self.report(report::below_assets(span));
        }
        self.params(&facts, transaction);
        self.routes.push(merged);
        self.matched.push(Matched { host, is_cut });
    }

    fn facts<'r>(&self, route: &'r RouteDecl) -> Facts<'r> {
        let types = &self.program.types;
        let is_unknown = |handler: &hir::HeaderRef| handler.target == Target::Error;
        let is_own = |one: &&OptionDecl| types.text(one.name.symbol) == "safe";
        let safe = route.options.iter().find(is_own);
        let is_word = |own: &OptionDecl| flag(self.program, own.site).is_some();
        let roles = params::roles(self.program, route);
        let has = |is_it: fn(&Types, Ty) -> bool| {
            let mut all = route.params.iter();
            all.any(|param| is_it(types, param.ty.ty))
        };
        Facts {
            is_safe: is_safe(self.program, route),
            is_safety_open: route.verb == Verb::Get && safe.is_some_and(|own| !is_word(own)),
            has_params: !route.handler.as_ref().is_some_and(is_unknown),
            has_open_param: has(params::is_reported),
            has_record_type: has(params::is_record),
            record: roles.iter().copied().find(|role| role.is_record()),
            has_json: roles.contains(&Role::Json),
            route,
            roles,
        }
    }

    /// The segments that a route writes itself, as many as there is room for.
    fn path(&mut self, facts: &Facts<'_>, room: usize) -> Vec<Segment> {
        let route = facts.route;
        let mut numbers: FxHashMap<Symbol, u32> = FxHashMap::default();
        for (n, param) in route.params.iter().enumerate() {
            numbers.entry(param.name.symbol).or_insert(n as u32);
        }
        let mut seen: FxHashMap<Symbol, Span> = FxHashMap::default();
        let mut path = Vec::with_capacity(route.path.segments.len().min(room));
        for (n, segment) in route.path.segments.iter().enumerate().take(room) {
            let (name, field, is_rest) = match segment {
                hir::Segment::Literal { text, .. } => {
                    path.push(Segment::Literal(text.clone()));
                    continue;
                }
                hir::Segment::Param { name, field } => (name, *field, false),
                hir::Segment::Rest(name) => (name, None, true),
            };
            let number = numbers.get(&name.symbol).copied();
            path.push(match is_rest {
                true => Segment::Rest(number),
                false => Segment::Param(number),
            });
            let before = seen.get(&name.symbol).copied();
            seen.entry(name.symbol).or_insert(name.span);
            let text = self.named(name.symbol);
            if is_rest && n + 1 < route.path.segments.len() {
                self.report(report::not_last(name.span, &text));
            } else if !facts.has_params {
                // What it names is not known.
            } else if let Some(first) = before {
                self.report(report::name_twice(name.span, &text, first));
            } else if let Some(number) = number {
                let found = field.and_then(|field| self.field(facts, number as usize, field));
                if let Some(report) = found {
                    self.report(report);
                }
            } else {
                self.report(report::no_param(name.span, &text));
            }
        }
        path
    }

    /// What is wrong with `{row.field}`.
    fn field(&mut self, facts: &Facts<'_>, n: usize, field: crate::ty::Name) -> Option<Diagnostic> {
        let types = &self.program.types;
        let param = &facts.route.params[n];
        let (name, text) = (self.named(param.name.symbol), self.named(field.symbol));
        let ty = param.ty.ty;
        match facts.roles[n] {
            Role::RowOfPath => {
                let row = types.resolve(types.without_null(ty));
                let def = types.row_table(row)?;
                let table = types.table(def)?;
                if self.of_paths.is_unique(def, table, field.symbol) {
                    return None;
                }
                let table = self.shown(row);
                Some(report::field_not_unique(field.span, &name, &text, &table))
            }
            Role::Segment if self.of_paths.is_given(types, ty) => {
                Some(report::field_of_no_row(field.span, &name, &text))
            }
            // The type is refused.
            _ => None,
        }
    }

    // ── Parameters ─────────────────────────────────────────────────────────

    /// Judges each parameter once: the first thing that is wrong is said.
    fn params(&mut self, facts: &Facts<'_>, transaction: Option<Switch>) {
        let route = facts.route;
        if !facts.has_params {
            return;
        }
        let mut seen = Seen::default();
        for (n, param) in route.params.iter().enumerate() {
            let role = facts.roles[n];
            if role == Role::Skipped {
                continue;
            }
            let is_first = seen.count(role);
            let span = match param.name.span.file == param.ty.span.file {
                true => param.name.span.cover(param.ty.span),
                false => param.name.span,
            };
            let place = match &route.handler {
                Some(handler) => Place::Handler(handler.name.span, span),
                None => Place::Own(span),
            };
            let report = self
                .of_segment(param, role, place)
                .or_else(|| self.scope(facts, param, role, place))
                .or_else(|| self.source(facts, param, role, place, is_first, transaction))
                .or_else(|| self.input(param, role, place));
            if let Some(report) = report {
                self.report(report);
            }
        }
        let has_socket = || {
            let mut all = route.params.iter();
            all.any(|param| is_socket(self.program, param))
        };
        // That a `ws` has a handler is said by others.
        if route.verb == Verb::Ws
            && !facts.has_open_param
            && route.handler.is_none()
            && !has_socket()
        {
            self.report(report::no_socket(route.path.span));
        }
    }

    /// The types that a segment can have (§12.2(2), §12.4(1)).
    fn of_segment(&mut self, param: &RouteParam, role: Role, place: Place) -> Option<Diagnostic> {
        let types = &self.program.types;
        let ty = param.ty.ty;
        let is_right = match role {
            Role::Rest => is_text(types, ty),
            Role::Segment => self.of_paths.is_given(types, ty),
            Role::RowOfPath => !types.is_nullable(ty),
            _ => true,
        };
        if is_right {
            return None;
        }
        let (name, shown) = (self.named(param.name.symbol), self.shown(ty));
        Some(match role {
            Role::Rest => report::rest_type(place, &name, &shown),
            _ => report::path_type(place, &name, &shown),
        })
    }

    /// The query behind `in` (§12.4(3)).
    fn scope(
        &self,
        facts: &Facts<'_>,
        param: &RouteParam,
        role: Role,
        place: Place,
    ) -> Option<Diagnostic> {
        let scope = param.scope?;
        let name = &*self.named(param.name.symbol);
        if !matches!(role, Role::RowOfPath | Role::RowOfQuery) {
            let shown = self.shown(param.ty.ty);
            return Some(report::scope_of_no_row(place, name, &shown));
        }
        if param.default.is_some() {
            return Some(report::scope_and_default(place, name));
        }
        let body = values::body(self.program, scope)?;
        if values::is_reported(self.program, body) {
            return None;
        }
        let read = body.params.iter().find_map(|&local| {
            let LocalOrigin::Earlier(n) = body.locals()[local].origin else {
                return None;
            };
            let role = facts.roles.get(n as usize)?;
            (!role.is_early()).then(|| &facts.route.params[n as usize])
        })?;
        let at = self.program.sites()[scope].span;
        let first = read.name;
        let read = self.named(first.symbol);
        Some(report::scope_reads(at, name, &read, first.span))
    }

    /// What a request has once or not at all: a connection and a body (the
    /// table of §12.4, and its rule 8).
    fn source(
        &self,
        facts: &Facts<'_>,
        param: &RouteParam,
        role: Role,
        place: Place,
        is_first: bool,
        transaction: Option<Switch>,
    ) -> Option<Diagnostic> {
        let name = &*self.named(param.name.symbol);
        let verb = facts.route.verb;
        match role {
            Role::Connection if verb != Verb::Ws => {
                Some(report::socket_elsewhere(place, name, verb_name(verb)))
            }
            Role::Connection if self.program.types.is_nullable(param.ty.ty) => {
                Some(report::maybe_socket(place, name))
            }
            Role::Connection if !is_first => Some(report::second_socket(place, name)),
            Role::RecordOfBody | Role::RecordOfQuery if !is_first => {
                Some(report::second_record(place, name))
            }
            // One rule or another refuses it if it is wrong, and which one
            // depends on the safety of the route.
            Role::Raw if facts.is_safety_open => None,
            Role::Raw if !facts.is_unsafe() => {
                Some(report::raw_without_body(place, name, &facts.words()))
            }
            Role::Json if !facts.is_unsafe() && !facts.is_safety_open => {
                Some(report::json_without_body(place, name, &facts.words()))
            }
            Role::Json if !is_first => Some(report::second_json(place, name)),
            Role::Json => {
                let of_body = |record| record == Role::RecordOfBody;
                let beside = facts.record.map(of_body);
                beside.map(|in_body| report::json_beside_record(place, name, in_body))
            }
            Role::Raw if facts.record == Some(Role::RecordOfQuery) => {
                Some(report::raw_beside_query(place, name))
            }
            Role::Raw if facts.record.is_some() => {
                Some(report::raw_beside(place, name, "the record"))
            }
            Role::Raw if facts.has_json => Some(report::raw_beside(place, name, "the `json`")),
            Role::Raw if !is_first => Some(report::second_raw(place, name)),
            Role::Raw => match transaction {
                Some(Switch::Word(false) | Switch::Reported) => None,
                _ => Some(report::raw_in_transaction(place, name)),
            },
            _ => None,
        }
    }

    /// The types that no request can give (§12.4(10)).
    fn input(&mut self, param: &RouteParam, role: Role, place: Place) -> Option<Diagnostic> {
        let ty = param.ty.ty;
        let refused = match role {
            Role::RecordOfBody => self.of_body.refused(ty),
            Role::RecordOfQuery | Role::Key => self.of_query.refused(ty),
            Role::LinkToken => self.program.types.is_nullable(ty).then_some(ty),
            _ => None,
        }?;
        let way_out = params::way_out(self.program, ty, refused);
        // Without its `?` such a type is right: the `?` is what is wrong.
        let is_whole = way_out == WayOut::Present || ty == refused;
        let shown = self.shown(ty);
        let inner = (!is_whole).then(|| self.shown(refused));
        let name = &*self.named(param.name.symbol);
        let inner = inner.as_deref();
        Some(report::no_input(place, name, &shown, inner, way_out))
    }

    // ── Options ────────────────────────────────────────────────────────────

    /// Judges the options that are written at one place. Of two with one name
    /// the first counts, and the other is reported by others.
    fn options(&mut self, options: &[OptionDecl], owner: Owner<'_>) -> Vec<Said> {
        let mut seen = [false; COUNT];
        let mut said = Vec::new();
        for own in options {
            let name = self.text(own.name.symbol);
            let Some(option) = RouteOption::from_name(name) else {
                let what = match owner {
                    Owner::Group => "a group",
                    Owner::Route(_) => "a route",
                };
                self.report(report::unknown_option(
                    own.name.span,
                    &shown::name(name),
                    what,
                ));
                continue;
            };
            if std::mem::replace(&mut seen[option as usize], true) {
                continue;
            }
            let report = self.misplaced(own, option, owner);
            let report = report.or_else(|| self.value(own.site, option));
            let host = (option == RouteOption::Host).then(|| {
                let host = values::host(self.program, own.site);
                let host = host.unwrap_or(Host::Site(own.site));
                let next = self.host_numbers.len() as u32;
                *self.host_numbers.entry(host).or_insert(next)
            });
            let is_had = match owner {
                Owner::Group => true,
                Owner::Route(facts) => facts.has(option),
            };
            said.push(Said {
                option,
                site: own.site,
                holds: is_had && report.is_none(),
                host,
            });
            if let Some(report) = report {
                self.report(report);
            }
        }
        said
    }

    /// Whether the option can be written here (the last column of §12.8).
    fn misplaced(
        &self,
        own: &OptionDecl,
        option: RouteOption,
        owner: Owner<'_>,
    ) -> Option<Diagnostic> {
        let is_right = match owner {
            Owner::Group => !matches!(
                option,
                RouteOption::Safe | RouteOption::Idempotent | RouteOption::Invalid
            ),
            Owner::Route(facts) => facts.has(option) || facts.is_excused(option),
        };
        if is_right {
            return None;
        }
        let what = match owner {
            Owner::Group => "a group".to_owned(),
            Owner::Route(_) if option == RouteOption::Invalid => {
                "a route without a record".to_owned()
            }
            Owner::Route(facts) => facts.words(),
        };
        let verb = match owner {
            Owner::Group => None,
            Owner::Route(facts) => Some(facts.route.verb),
        };
        report::misplaced(own.name.span, option, &what, verb)
    }

    /// What is wrong with the value of an option, as far as it can be told
    /// before the program runs (SFI-271).
    fn value(&self, site: SiteId, option: RouteOption) -> Option<Diagnostic> {
        let at = self.program.sites()[site].span;
        match option {
            RouteOption::Host => {
                let is_none = values::host(self.program, site).is_none();
                is_none.then(|| report::no_host(at, &shown::name(values::text(self.program, site))))
            }
            _ if switch(self.program, site) == Switch::Late => report::no_word(at, option),
            _ => None,
        }
    }
}

/// How many options there are.
const COUNT: usize = RouteOption::Host as usize + 1;

/// What a route has had so far of what it can have once.
#[derive(Default)]
struct Seen {
    sockets: bool,
    records: bool,
    raws: bool,
    jsons: bool,
}

impl Seen {
    /// Whether the parameter is the first of its role.
    fn count(&mut self, role: Role) -> bool {
        let seen = match role {
            Role::Connection => &mut self.sockets,
            Role::RecordOfBody | Role::RecordOfQuery => &mut self.records,
            Role::Raw => &mut self.raws,
            Role::Json => &mut self.jsons,
            _ => return true,
        };
        !std::mem::replace(seen, true)
    }
}
