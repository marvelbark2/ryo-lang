//! The headers of routes and of the groups around them (§12.1 to §12.4, §12.8,
//! §14.9(1)).
//!
//! Three steps, none of which reads a slot:
//!
//! 1. [`site_type`] is asked while bodies are checked: it has the type that an
//!    option expects of its value, and a parameter of the query after `in`;
//! 2. [`fill_origins`] says in each header where the parameters come from;
//! 3. [`check`](check()) checks the headers and makes [`Routes`], in which
//!    groups are merged into their routes. Whoever comes later reads those and
//!    need not know that there are groups.
//!
//! # Interim readings
//!
//! The specification is silent or unclear in some places. Until it says
//! more, these readings hold:
//!
//! - *Paths* (§12.2). A path is compared as it is written, and nothing in it is
//!   decoded: `/%61` is not `/a` (SFI-379). The path `/`, of a group too, has no
//!   segment and adds none. A name stands in a path once, so the second of
//!   `/{x}/{x}` is refused (SFI-383), and so is that of `/{row}/{row.f}`
//!   (SFI-529). What a group names in braces is refused at the group, and the
//!   route may have a parameter of that name. A full path has [`MAX_SEGMENTS`] at
//!   most (§1.4, SFI-588). No mistake in a segment behind that is told, and the
//!   route is compared with no other. A parameter that is named there is still one
//!   of the path, and its type is judged as such.
//! - *Rows* (§12.4(2), (3)). `/{shelf.id}` is refused, for `/{shelf}` says it
//!   already, and so is `/{book.isbn}` for an `isbn: str key`; an
//!   `isbn: str key unique` can be written out. With `unique(floor, wing)`
//!   neither `floor` nor `wing` is enough to find a shelf. Whoever writes an `in`
//!   cannot write a default as well (SFI-243). The query behind `in` cannot use
//!   a key of the query string, a body or a token, for the row is looked for
//!   before those are read (SFI-411).
//! - *Bodies* (§12.4). A record with a `?` is a record all the same, so it is the
//!   second beside another (SFI-599). An error has fields and is no record. A
//!   `stream<bytes>` stands beside no `json` and no second stream (SFI-412).
//! - *What a request can bring* (§12.4(10), SFI-509). The list is closed. Many
//!   types of the library do not tell what is in them, and all of those are
//!   refused but five. A `Path` and a `Url` are read like texts. An `Upload` is
//!   a file in a form, so it has to be somewhere in the record of a body. A
//!   `Socket` and a `LinkToken` stand behind the name of a parameter and nowhere
//!   deeper; `[Shelf]` and `[stream<bytes>]` are refused for the same reason.
//!   `LinkToken?` and `stream<bytes>?` are refused, as both are always there,
//!   while `shelf: Shelf?` is right where the query string names the shelf.
//! - *Two routes that answer the same* (§12.2(8), SFI-384). `/{shelf}` and
//!   `/{shelf.room}` collide, as a request does not know the names in braces.
//!   That two hosts are the same is seen if both are texts, without regard to
//!   capitals and ports (`shop.example` and `shop.example.` stay two), if both
//!   are one top-level `let`, or if both routes have it from one group, be it
//!   right or refused. The rest has to be compared when the program starts.
//! - *Values of options* (§12.8, SFI-271, SFI-510). `public`, `safe`,
//!   `transaction` and `idempotent` have to be the word `true` or `false`; any
//!   other `bool` is refused. So is a text for `host` that has nothing but a
//!   port. No other value is looked at.
//! - *Options that do not hold* (§12.3(3), SFI-600). One that is refused is not in force,
//!   and neither is the one further out that it stands for. If a group says one
//!   that a route in it cannot have, it passes that route over, and nothing is
//!   said. An `invalid` is not refused if any parameter has the type of a
//!   record: what keeps the record from being read has its own report.
//! - *A handler that is not known.* Behind `=> f` with no such `f`, nobody knows
//!   the parameters, and nothing is reported that depends on them.
//! - *A `safe` that is no word* (SFI-601). Nobody knows whether such a `get` is safe. Its
//!   [`Route`] says that it is, as if there were no `safe`. Options that only
//!   one kind of `get` can have, and a `stream<bytes>`, are not out of place
//!   then; a `transaction` that is no word still has its own report. A
//!   `json` is refused only beside a record or a second `json`, which is wrong
//!   either way.
//! - *Links* (§13.5(3), SFI-390, SFI-602). [`Routes::led`] passes over verbs and hosts. Where
//!   patterns are equal, the first route is the one. A hole faces a parameter
//!   or a rest, and never a word of the path. A path leads to a route whose
//!   header is wrong, too, so that the link to it is not wrong as well.
//! - *One report.* A segment, a parameter with its `in`, and an option with its
//!   value have one report each, for the first rule that has something against
//!   them.

mod check;
mod inputs;
pub mod origin;
mod params;
mod report;
mod shown;
mod site;
#[cfg(test)]
mod tests;
mod tree;
mod values;

use crate::hir::{
    BodyOwner, DefKind, ExprKind, LiteralKind, OptionDecl, Program, ProgramBuilder, RouteDecl, Verb,
};
use crate::ty::{DefId, IdMap, SiteId, Ty};
use ryo_base::{Diagnostic, Span};

/// How many segments the full path of a route may have, those of the groups
/// around it included (§1.4). Each route keeps a path of its own, so without a
/// limit a long one of a group would count as often as the group has routes. A
/// group is held to it too, whether or not a route is in it.
pub const MAX_SEGMENTS: usize = 256;

/// The options of §12.8.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RouteOption {
    /// `public` (§12.10).
    Public,
    /// `safe` (§12.9).
    Safe,
    /// `transaction` (§19.2).
    Transaction,
    /// `isolation` (§19.7).
    Isolation,
    /// `timeout` (§11.5).
    Timeout,
    /// `max_body` (§12.5).
    MaxBody,
    /// `rate_limit` (§12.14).
    RateLimit,
    /// `idempotent` (§12.14).
    Idempotent,
    /// `cors` (§12.13).
    Cors,
    /// `cache` (§13.7).
    Cache,
    /// `invalid` (§15.3).
    Invalid,
    /// `error_page` (§13.6).
    ErrorPage,
    /// `use` (§12.12).
    Use,
    /// `host` (§12.2).
    Host,
}

impl RouteOption {
    /// The option with this name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<RouteOption> {
        Some(match name {
            "public" => RouteOption::Public,
            "safe" => RouteOption::Safe,
            "transaction" => RouteOption::Transaction,
            "isolation" => RouteOption::Isolation,
            "timeout" => RouteOption::Timeout,
            "max_body" => RouteOption::MaxBody,
            "rate_limit" => RouteOption::RateLimit,
            "idempotent" => RouteOption::Idempotent,
            "cors" => RouteOption::Cors,
            "cache" => RouteOption::Cache,
            "invalid" => RouteOption::Invalid,
            "error_page" => RouteOption::ErrorPage,
            "use" => RouteOption::Use,
            "host" => RouteOption::Host,
            _ => return None,
        })
    }

    /// Whether a route with this verb, which is safe or not, has the option if a
    /// group around it says so. `transaction`, `isolation`, `cache` and `error_page`
    /// pass over some routes, which is no mistake: a group may have others too
    /// (§16.4(11)). `safe`, `idempotent` and `invalid` are of single routes, so
    /// a group that says one is refused and none of its routes has it. A `use`
    /// around a `ws` holds, and is refused there (§12.12(5)).
    #[must_use]
    pub const fn reaches(self, verb: Verb, is_safe: bool) -> bool {
        match self {
            RouteOption::Public
            | RouteOption::Timeout
            | RouteOption::MaxBody
            | RouteOption::RateLimit
            | RouteOption::Cors
            | RouteOption::Use
            | RouteOption::Host => true,
            RouteOption::Cache => matches!(verb, Verb::Get),
            RouteOption::Transaction | RouteOption::Isolation => {
                !is_safe && !matches!(verb, Verb::Ws)
            }
            RouteOption::ErrorPage => !matches!(verb, Verb::Ws),
            RouteOption::Safe | RouteOption::Idempotent | RouteOption::Invalid => false,
        }
    }
}

/// Whether a route is safe (§12.9): a `get`, unless its own `safe` is `false`.
/// No group says that (§12.8).
#[must_use]
pub fn is_safe(program: &Program, route: &RouteDecl) -> bool {
    let is_own = |option: &&OptionDecl| program.types.text(option.name.symbol) == "safe";
    let own = route.options.iter().find(is_own);
    route.verb == Verb::Get && own.and_then(|own| flag(program, own.site)) != Some(false)
}

/// What an option says, if its value is the word `true` or `false`. `None` for
/// any other value.
#[must_use]
pub fn flag(program: &Program, site: SiteId) -> Option<bool> {
    let body = program.body(program.body_of(BodyOwner::Site(site), &[])?);
    match &body.expr(body.root).kind {
        ExprKind::Literal(literal) => match literal.kind {
            LiteralKind::True => Some(true),
            LiteralKind::False => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// An option that holds for a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InForce {
    /// Which.
    pub option: RouteOption,
    /// Its value, whose body has the expression.
    pub site: SiteId,
    /// The route or the group that says it.
    pub of: DefId,
}

/// A segment of a full path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    /// This text, as it is written.
    Literal(Box<str>),
    /// One segment: the parameter with this number. A path that names one that
    /// the route does not declare has `None`, and a report.
    ///
    /// A parameter in the path of a group has `None` and a report always, even
    /// if the route declares one with its name. Of two parameters with one name
    /// it is the first.
    Param(Option<u32>),
    /// All that is left, in the same way.
    Rest(Option<u32>),
}

/// A route with all that the groups around it say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// Its definition, whose header has the parameters with their origins.
    pub def: DefId,
    /// The verb.
    pub verb: Verb,
    /// The path, those of the groups first. Of one with more than
    /// [`MAX_SEGMENTS`] these are the first of them, and a [`Segment::Rest`] of
    /// `None` stands for the others; it or a group around it has a report.
    pub path: Vec<Segment>,
    /// Where the path of the route itself is written.
    pub span: Span,
    /// The groups, the outermost first.
    pub groups: Vec<DefId>,
    /// The `require` lines of the groups, in the order in which they are
    /// evaluated (§12.6(3)).
    pub guards: Vec<SiteId>,
    /// The options that hold, by [`RouteOption`]. `use` is there once for each
    /// that adds to it, the outermost first; any other option at most once.
    ///
    /// An option whose value was reported by others is among them, so a value
    /// may have another type than its option asks for.
    pub options: Vec<InForce>,
    /// Whether it says `public: true`. One that says something else than a word
    /// has a report and is not public.
    pub is_public: bool,
    /// Whether it is safe (§12.9).
    pub is_safe: bool,
    /// Whether its turn has a transaction that can write (§19.2).
    pub has_transaction: bool,
    /// Whether it says `idempotent: true`.
    pub is_idempotent: bool,
}

impl Route {
    /// The options of this kind that hold.
    pub fn option(&self, option: RouteOption) -> impl Iterator<Item = &InForce> {
        self.options.iter().filter(move |one| one.option == option)
    }
}

/// A piece of the path in a literal of the type `Path`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Piece<'a> {
    /// A segment without a hole, as it is written.
    Literal(&'a str),
    /// A segment that is one hole.
    Hole,
}

/// What a path literal leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Led {
    /// The route.
    pub route: DefId,
    /// For each hole, in order, the parameter that it fills.
    ///
    /// It is `None` where the pattern has a [`Segment::Param`] or
    /// [`Segment::Rest`] of `None`: that segment has its report, and nothing is
    /// known of the type that the hole should have. A rest that takes several
    /// holes is there once for each of them.
    pub holes: Vec<Option<u32>>,
}

/// The routes of a program.
#[derive(Debug, Clone, Default)]
pub struct Routes {
    routes: Vec<Route>,
    places: IdMap<DefId, usize>,
    tree: tree::Tree,
}

impl Routes {
    /// Keeps the routes, in the order of their definitions.
    #[must_use]
    pub fn new(mut routes: Vec<Route>) -> Routes {
        routes.sort_by_key(|route| route.def);
        let places = routes.iter().enumerate().map(|(n, route)| (route.def, n));
        Routes {
            places: places.collect(),
            tree: tree::Tree::new(&routes),
            routes,
        }
    }

    /// All of them. One whose header is wrong is among them with what is
    /// right in it.
    #[must_use]
    pub fn all(&self) -> &[Route] {
        &self.routes
    }

    /// The route with this definition.
    #[must_use]
    pub fn get(&self, def: DefId) -> Option<&Route> {
        self.places.get(def).map(|&n| &self.routes[n])
    }

    /// The most specific route, of any verb, whose pattern the path matches,
    /// where a hole faces only a parameter (§13.5(3)).
    ///
    /// Hosts are left aside: a path in a program names none, so a route that has
    /// a `host` is neither preferred nor passed over. Among routes with equal
    /// patterns, of several verbs or hosts, the first by its definition is
    /// the answer. A parameter and a rest take a piece that is written out as
    /// well as a hole, but no empty one, and a rest takes one piece or more.
    #[must_use]
    pub fn led(&self, path: &[Piece<'_>]) -> Option<Led> {
        self.tree.led(&self.routes, path)
    }
}

/// What type a route or a group asks of the value of an option, or a parameter
/// of the query after `in`. `None` for any other site, for an unknown option, and
/// where the header is too wrong to say.
#[must_use]
pub fn site_type(program: &mut ProgramBuilder, site: SiteId) -> Option<Ty> {
    site::site_type(program, site)
}

/// Fills `RouteParam::origin` of every route.
pub fn fill_origins(program: &mut Program) {
    for id in program.defs().ids().collect::<Vec<_>>() {
        let DefKind::Route(route) = &program.def(id).kind else {
            continue;
        };
        let origins = params::origins(program, route);
        if let DefKind::Route(route) = &mut program.def_mut(id).kind {
            for (param, origin) in route.params.iter_mut().zip(origins) {
                param.origin = Some(origin);
            }
        }
    }
}

/// Checks the headers of routes and groups.
///
/// Behind `=> f` the header has the names, types and spans of the parameters of
/// `f`, and neither its defaults nor a scope: whoever asks for a default looks
/// at the parameter of `f` with the same number. A handler that is
/// `Target::Error` was reported, and nothing more is said of the parameters.
///
/// A program does not say which of its declarations have a syntax error, so
/// there may be reports about what is left of such a header, such as a name in
/// its path that the parser has refused. Whoever calls this has to drop every
/// report whose place is in a declaration that is
/// [`unparsed`](crate::names::Declaration::unparsed), as one mistake has one
/// report.
#[must_use]
pub fn check(program: &Program) -> (Routes, Vec<Diagnostic>) {
    check::check(program)
}
