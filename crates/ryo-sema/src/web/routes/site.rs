//! The type that a header asks of an expression in it.

use super::RouteOption;
use super::params::roles;
use crate::hir::{DefKind, Parent, Program, ProgramBuilder, SiteKind, Target};
use crate::ty::{DefId, SiteId, Ty};

pub(super) fn site_type(program: &mut ProgramBuilder, site: SiteId) -> Option<Ty> {
    let own = program.program().sites()[site];
    let kind = &program.program().def(own.owner).kind;
    match own.kind {
        SiteKind::Option(name) if matches!(kind, DefKind::Route(_) | DefKind::Group(_)) => {
            let option = RouteOption::from_name(program.types().text(name))?;
            option_type(program, option, own.owner)
        }
        SiteKind::Scope(n) => {
            let DefKind::Route(route) = kind else {
                return None;
            };
            let ty = route.params.get(n as usize)?.ty.ty;
            let types = program.types_mut();
            let row = types.resolve(types.without_null(ty));
            types.row_table(row)?;
            Some(types.query(row))
        }
        _ => None,
    }
}

fn option_type(program: &mut ProgramBuilder, option: RouteOption, owner: DefId) -> Option<Ty> {
    let library = |program: &mut ProgramBuilder, name: &str| {
        let def = library_def(program.program(), name)?;
        Some(program.types_mut().declared(def, &[]))
    };
    Some(match option {
        RouteOption::Public
        | RouteOption::Safe
        | RouteOption::Transaction
        | RouteOption::Idempotent => Ty::BOOL,
        RouteOption::Isolation => library(program, "Isolation")?,
        RouteOption::Timeout => Ty::DURATION,
        RouteOption::MaxBody => Ty::INT,
        RouteOption::RateLimit => library(program, "Rate")?,
        RouteOption::Cors => library(program, "Cors")?,
        RouteOption::Cache => library(program, "CachePolicy")?,
        RouteOption::Invalid => invalid_type(program, owner)?,
        RouteOption::ErrorPage => {
            let error = library(program, "Error")?;
            program.types_mut().function(&[error], Ty::HTML)
        }
        RouteOption::Use => {
            let request = library(program, "Request")?;
            let response = library(program, "Response")?;
            let types = program.types_mut();
            let next = types.function(&[], response);
            let around = types.function(&[request, next], response);
            types.list(around)
        }
        RouteOption::Host => Ty::STR,
    })
}

/// A function of the parameters of the route, with a `Form` in the place of
/// its record (§15.3). There is none without a record, nor with two.
fn invalid_type(program: &mut ProgramBuilder, owner: DefId) -> Option<Ty> {
    let DefKind::Route(route) = &program.program().def(owner).kind else {
        return None;
    };
    if matches!(&route.handler, Some(handler) if handler.target == Target::Error) {
        return None;
    }
    let mut params: Vec<Ty> = route.params.iter().map(|param| param.ty.ty).collect();
    let roles = roles(program.program(), route);
    let mut records = (0..roles.len()).filter(|&n| roles[n].is_record());
    let (record, None) = (records.next()?, records.next()) else {
        return None;
    };
    let form = library_def(program.program(), "Form")?;
    let types = program.types_mut();
    let of = types.without_null(params[record]);
    params[record] = types.declared(form, &[of]);
    Some(types.function(&params, Ty::HTML))
}

/// A type of the library. Its definitions come before those of the program,
/// so that no search goes through these.
fn library_def(program: &Program, name: &str) -> Option<DefId> {
    let types = &program.types;
    let all = program.defs().iter();
    let mut own = all.take_while(|(_, def)| matches!(def.parent, Parent::Library(_)));
    let is_it = |&(id, _): &(DefId, _)| {
        types.decl_kind(id).is_some() && types.text(types.decl_name(id)) == name
    };
    own.find(is_it).map(|(id, _)| id)
}
