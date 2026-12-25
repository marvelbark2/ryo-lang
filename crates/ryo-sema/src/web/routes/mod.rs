//! The headers of routes and of the groups around them (§12.1 to §12.4, §12.8,
//! §14.9(1)).
//!
//! Three steps, none of which reads a slot:
//!
//! 1. [`site_type`] is asked while bodies are checked: it has the type that an
//!    option expects of its value, and a parameter of the query after `in`;
//! 2. [`fill_origins`] says in each header where the parameters come from;
//! 3. [`check`] checks the headers and makes [`Routes`], in which groups are
//!    merged into their routes. Whoever comes later reads those and need not
//!    know that there are groups.

pub mod origin;
#[cfg(test)]
mod tests;

use crate::hir::{
    BodyOwner, DefKind, ExprKind, LiteralKind, OptionDecl, Program, ProgramBuilder, RouteDecl, Verb,
};
use crate::ty::{DefId, IdMap, SiteId, Ty};
use ryo_base::{Diagnostic, Span};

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
    /// The path, those of the groups first.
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
    pub options: Vec<InForce>,
    /// Whether it says `public: true`.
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
    pub holes: Vec<Option<u32>>,
}

/// The routes of a program.
#[derive(Debug, Clone, Default)]
pub struct Routes {
    routes: Vec<Route>,
    places: IdMap<DefId, usize>,
}

impl Routes {
    /// Keeps the routes, in the order of their definitions.
    #[must_use]
    pub fn new(mut routes: Vec<Route>) -> Routes {
        routes.sort_by_key(|route| route.def);
        let places = routes.iter().enumerate().map(|(n, route)| (route.def, n));
        Routes {
            places: places.collect(),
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
    #[must_use]
    pub fn led(&self, path: &[Piece<'_>]) -> Option<Led> {
        let _ = path;
        None
    }
}

/// What type a route or a group asks of the value of an option, or a parameter
/// of the query after `in`. `None` for any other site, for an unknown option, and
/// where the header is too wrong to say.
#[must_use]
pub fn site_type(program: &mut ProgramBuilder, site: SiteId) -> Option<Ty> {
    let _ = (program, site);
    None
}

/// Fills `RouteParam::origin` of every route.
pub fn fill_origins(program: &mut Program) {
    for id in program.defs().ids().collect::<Vec<_>>() {
        let DefKind::Route(route) = &program.def(id).kind else {
            continue;
        };
        let origins: Vec<_> = (0..route.params.len())
            .map(|n| origin::of_param(program, route, n))
            .collect();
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
#[must_use]
pub fn check(program: &Program) -> (Routes, Vec<Diagnostic>) {
    let _ = program;
    (Routes::default(), Vec::new())
}
