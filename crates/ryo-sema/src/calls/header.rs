//! What the runtime does for a route beside its body: it finds the values of
//! the parameters (§12.4), and calls the functions that the options in force
//! have (§12.8). Those of `error_page` and `invalid` it calls when the route has
//! failed, so they stand here for what they read alone ([`Place::Page`]).

use super::acts::{Acts, Finder, Shared, is_function_name};
use super::{Act, Doer, Place, Unit, unit_nodes};
use crate::hir::{
    Body, BodyId, BodyOwner, DefKind, ExprId, ExprKind, IdVec, Origin, Parent, Program, RouteDecl,
    Target,
};
use crate::ty::{DefId, ParamDefault, SiteId, Ty, TyKind, Types};
use crate::web::routes::{RouteOption, is_safe, origin};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_sig::{Effect, Effects};

/// Makes the header of every route. The acts of all bodies are there, since
/// those of an option say which functions it names.
pub(super) fn of_routes<'p>(shared: &mut Shared<'p>, bodies: &mut IdVec<BodyId, Acts<'p>>) {
    let program = shared.program;
    // What an option has, which may stand on a group with many routes.
    let mut options: FxHashMap<SiteId, Functions<'p>> = FxHashMap::default();
    for (id, body) in program.bodies().iter() {
        let BodyOwner::Def(def) = body.owner else {
            continue;
        };
        let DefKind::Route(route) = &program.def(def).kind else {
            continue;
        };
        let mut finder = Finder::new(shared, Unit::Body(id));
        bind(&mut finder, route);
        for (name, site) in in_force(program, def, route) {
            let option = RouteOption::from_name(program.types.text(name));
            // Those of `use` are functions with slots of their own, and add up.
            if option == Some(RouteOption::Use) {
                continue;
            }
            let place = match option {
                Some(RouteOption::Invalid | RouteOption::ErrorPage) => Place::Page,
                _ => Place::Handed,
            };
            let functions = options
                .entry(site)
                .or_insert_with(|| Functions::of(finder.shared, bodies, site));
            if functions.has_gap {
                finder.gap();
            }
            for what in &functions.all {
                finder.given(place, what.clone());
            }
        }
        bodies[id].header = finder.found;
    }
}

/// The options that hold for a route, each once: that of the route, or of the
/// nearest group which says it.
fn in_force(program: &Program, def: DefId, route: &RouteDecl) -> Vec<(ryo_base::Symbol, SiteId)> {
    let is_safe = is_safe(program, route);
    let mut decided = FxHashSet::default();
    let mut found = Vec::new();
    let mut around = Some(def);
    while let Some(id) = around {
        let definition = program.def(id);
        for option in definition.kind.options() {
            let name = option.name.symbol;
            let known = RouteOption::from_name(program.types.text(name));
            let holds = id == def || known.is_none_or(|own| own.reaches(route.verb, is_safe));
            if holds && decided.insert(name) {
                found.push((name, option.site));
            }
        }
        around = match definition.parent {
            Parent::Def(group) => Some(group),
            Parent::Module(_) | Parent::Library(_) => None,
        };
    }
    found
}

/// The functions that the value of an option has.
struct Functions<'p> {
    all: Vec<Doer<'p>>,
    /// Whether the value is not known.
    has_gap: bool,
}

impl<'p> Functions<'p> {
    /// Those that the value names or has written in it. If it yields a
    /// function without saying which, it is any of that type.
    fn of(shared: &mut Shared<'p>, bodies: &IdVec<BodyId, Acts<'p>>, site: SiteId) -> Self {
        let program = shared.program;
        let Some(id) = program.body_of(BodyOwner::Site(site), &[]) else {
            return Functions {
                all: Vec::new(),
                has_gap: true,
            };
        };
        let body = program.body(id);
        let unit = Unit::Body(id);
        let mut all: Vec<Doer<'p>> = Vec::new();
        for node in unit_nodes(program, unit) {
            for act in bodies[id].of(node) {
                let what = match act {
                    Act::Names(what) => what,
                    // One that is over with the evaluation is of no route.
                    Act::Given { place, what } if !place.is_over() => what,
                    _ => continue,
                };
                let counts = matches!(what, Doer::Unit(_) | Doer::Entry { .. } | Doer::Client(_));
                if counts && !all.contains(what) {
                    all.push(what.clone());
                }
            }
        }
        if let Some(ty) = unnamed_function(&program.types, body) {
            all.extend(shared.summary(ty).filter(|what| !all.contains(what)));
        }
        Functions {
            all,
            has_gap: shared.unknown.contains(&unit),
        }
    }
}

/// The type of the value of a body, if that is a function which is neither
/// written there nor named.
fn unnamed_function(types: &Types, body: &Body) -> Option<Ty> {
    let ty = types.without_null(body.expr(body.root).ty);
    let is_function = matches!(types.kind(types.resolve(ty)), TyKind::Function(..));
    let says_which = |mut id: ExprId| {
        loop {
            match &body.expr(id).kind {
                ExprKind::Convert { operand, .. } => id = *operand,
                ExprKind::Lambda(_) => return true,
                ExprKind::Name(name) => return is_function_name(name),
                _ => return false,
            }
        }
    };
    (is_function && !says_which(body.root)).then_some(ty)
}

/// Finds the values of the parameters.
fn bind<'p>(finder: &mut Finder<'_, 'p>, route: &'p RouteDecl) {
    let program = finder.shared.program;
    let types = finder.types();
    // Behind `=>` there is a function: its parameters stand in the header, its
    // defaults do not.
    let handler = route.handler.as_ref().map(|handler| handler.target);
    let signature = match handler {
        Some(Target::Def(def)) => program.def(def).kind.signature(),
        Some(Target::Error) => {
            finder.gap();
            None
        }
        _ => None,
    };
    for (n, param) in route.params.iter().enumerate() {
        // Asked of the header, since the slot for it may not be filled yet.
        let origin = origin::of_param(program, route, n);
        let ty = types.without_null(param.ty.ty);
        if let Some(table) = types.row_table(ty) {
            finder.does(Effects::NONE.with(Effect::DbRead), false);
            finder.reads(table);
        } else if origin != Origin::Connection {
            let what = finder.decodes(ty, true);
            finder.found.extend(what.map(Act::Runs));
        }
        let own = [param.scope, param.default].into_iter().flatten();
        let of_handler = signature.and_then(|signature| match signature.params.get(n)?.default {
            ParamDefault::Site(site) => Some(site),
            _ => None,
        });
        for site in own.chain(of_handler) {
            finder.runs_site(site);
        }
    }
}
