//! From where a route takes each of its parameters (§12.4).

use crate::calls::acts::is_library_type;
use crate::hir::{Origin, Program, RouteDecl, Segment, Verb};
use crate::ty::{Scalar, TyKind};

/// Where the parameter with this number comes from. The header alone decides
/// it, right or wrong: a header that breaks a rule of §12.4 has an answer too.
///
/// # Panics
///
/// If the route has no such parameter.
#[must_use]
pub fn of_param(program: &Program, route: &RouteDecl, param: usize) -> Origin {
    let types = &program.types;
    let (name, ty) = (route.params[param].name.symbol, route.params[param].ty.ty);
    let is_row = types.row_table(types.without_null(ty)).is_some();
    for segment in &route.path.segments {
        match segment {
            Segment::Param { name: own, field } if own.symbol == name => {
                return match is_row {
                    true => Origin::PathRow(field.map(|field| field.symbol)),
                    false => Origin::Path,
                };
            }
            Segment::Rest(own) if own.symbol == name => return Origin::PathRest,
            _ => {}
        }
    }
    if is_row {
        return Origin::QueryRow;
    }
    if is_library_type(program, ty, "Socket") {
        return Origin::Connection;
    }
    if is_library_type(program, ty, "LinkToken") {
        return Origin::LinkToken;
    }
    let has_body = !matches!(route.verb, Verb::Get | Verb::Ws);
    let ty = types.base(types.without_null(types.resolve(ty)));
    match types.kind(ty) {
        TyKind::Stream(_) => Origin::RawBody,
        TyKind::Scalar(Scalar::Json) => Origin::JsonBody,
        _ if types.fields(ty).is_none() => Origin::QueryKey,
        _ if has_body => Origin::RecordBody,
        _ => Origin::RecordQuery,
    }
}
