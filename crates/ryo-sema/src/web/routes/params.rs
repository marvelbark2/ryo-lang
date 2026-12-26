//! What each parameter of a route is, for the rules that count them.

use super::origin;
use super::report::WayOut;
use crate::calls::acts::is_library_type;
use crate::hir::{Origin, Program, RouteDecl, RouteParam, RoutePath, Segment};
use crate::ty::{DeclKind, DefId, Scalar, TableDecl, Ty, TyKind, TypeId, Types};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::Symbol;

/// What a parameter is. [`Origin`] says where a value would come from and goes
/// by the shape of its type; this says what the rules of §12.4 count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    /// Nothing is said of it: its type was reported, or its name.
    Skipped,
    /// A segment of the path.
    Segment,
    /// All segments that are left.
    Rest,
    /// A row, by a segment of the path.
    RowOfPath,
    /// A row, by a key of the query string.
    RowOfQuery,
    /// A `Socket`.
    Connection,
    /// A `LinkToken`.
    LinkToken,
    /// A record from the body.
    RecordOfBody,
    /// A record from the query string.
    RecordOfQuery,
    /// A `stream<bytes>`.
    Raw,
    /// A `json`.
    Json,
    /// A key of the query string, or something that is none of all these and
    /// so can only be refused.
    Key,
}

impl Role {
    pub(super) const fn is_record(self) -> bool {
        matches!(self, Role::RecordOfBody | Role::RecordOfQuery)
    }

    /// Whether it is there before a query that finds a row is made.
    pub(super) const fn is_early(self) -> bool {
        matches!(
            self,
            Role::Segment | Role::Rest | Role::RowOfPath | Role::RowOfQuery | Role::Skipped
        )
    }
}

/// Where all parameters of a route come from, in their order.
///
/// [`origin::of_param`] goes through the path for each parameter that it is
/// asked about, and a header can have thousands of both. It goes through all
/// links of a chain of refinements as well. So it is asked about a header with
/// nothing in it but that parameter, whose type is [`short`], and the segment
/// that names it, and what an answer costs does not grow with either.
pub(super) fn origins(program: &Program, route: &RouteDecl) -> Vec<Origin> {
    let mut segments: FxHashMap<Symbol, &Segment> = FxHashMap::default();
    for segment in &route.path.segments {
        if let Segment::Param { name, .. } | Segment::Rest(name) = segment {
            segments.entry(name.symbol).or_insert(segment);
        }
    }
    let mut alone = RouteDecl {
        verb: route.verb,
        path: RoutePath {
            segments: Vec::new(),
            span: route.path.span,
        },
        params: Vec::new(),
        options: Vec::new(),
        handler: None,
    };
    let origins = route.params.iter().map(|param| {
        alone.path.segments.clear();
        let segment = segments.get(&param.name.symbol);
        alone.path.segments.extend(segment.copied().cloned());
        let mut param = param.clone();
        param.ty.ty = short(&program.types, param.ty.ty);
        alone.params.clear();
        alone.params.push(param);
        origin::of_param(program, &alone, 0)
    });
    origins.collect()
}

/// The roles of all parameters of a route, in their order.
pub(super) fn roles(program: &Program, route: &RouteDecl) -> Vec<Role> {
    let types = &program.types;
    let mut names: FxHashSet<Symbol> = FxHashSet::default();
    let params = route.params.iter().zip(origins(program, route));
    let roles = params.map(|(param, origin)| {
        let ty = param.ty.ty;
        match !names.insert(param.name.symbol) || is_reported(types, ty) {
            true => Role::Skipped,
            false => role(types, ty, origin),
        }
    });
    roles.collect()
}

/// The role of a parameter that has this type and comes from there.
pub(super) fn role(types: &Types, ty: Ty, origin: Origin) -> Role {
    let is_record = || is_record(types, ty);
    match origin {
        Origin::Path => Role::Segment,
        Origin::PathRest => Role::Rest,
        Origin::PathRow(_) => Role::RowOfPath,
        Origin::QueryRow => Role::RowOfQuery,
        Origin::Connection => Role::Connection,
        Origin::LinkToken => Role::LinkToken,
        Origin::RecordBody if is_record() => Role::RecordOfBody,
        Origin::RecordQuery if is_record() => Role::RecordOfQuery,
        Origin::RawBody if is_raw(types, ty) => Role::Raw,
        Origin::JsonBody => Role::Json,
        Origin::RecordBody | Origin::RecordQuery | Origin::RawBody | Origin::QueryKey => Role::Key,
    }
}

/// The type in a writing that has at most one refinement around its base.
///
/// `type B = A(..9)` refines what may be a refinement itself, and so on without
/// an end. [`Types::base`], and all who ask it, take a step for each link of such
/// a chain at every call, so a route would pay for all of it. The identity of a
/// refinement has all conditions around the one base, and is known by one read.
/// Any other type has no such links and comes back as it is written.
///
/// It serves to tell what a type is, and is not for messages: in an identity the
/// names of records and aliases are gone.
///
/// Not chosen: to remember the base of each type that was asked about.
/// [`site_type`](super::site_type) is asked for one site at a time and has
/// nowhere to keep it.
pub(super) fn short(types: &Types, ty: Ty) -> Ty {
    let some = types.resolve(types.without_null(ty));
    match types.kind(some) {
        TyKind::Refined(..) => types.try_identity(ty).map_or(ty, TypeId::as_ty),
        _ => ty,
    }
}

/// The type without names of aliases and conditions.
pub(super) fn base(types: &Types, ty: Ty) -> Ty {
    types.base(short(types, ty))
}

/// The type of a parameter without names of aliases, `?` and conditions.
fn bare(types: &Types, ty: Ty) -> Ty {
    types.base(types.without_null(short(types, ty)))
}

/// Whether the type is one that an error was reported for.
pub(super) fn is_reported(types: &Types, ty: Ty) -> bool {
    match types.kind(bare(types, ty)) {
        TyKind::Error => true,
        TyKind::Stream(item) => bare(types, item) == Ty::ERROR,
        _ => false,
    }
}

/// Whether the type is a record type, written in place or declared. Errors and
/// some types of the library have fields too and are none.
pub(super) fn is_record(types: &Types, ty: Ty) -> bool {
    match types.kind(bare(types, ty)) {
        TyKind::Record(_) => true,
        // The name of an alias is still there only if it is one of a record
        // type that reaches itself.
        TyKind::Declared(def, _) | TyKind::Recursive(def, _) => matches!(
            types.decl_kind(def),
            Some(DeclKind::Record | DeclKind::Alias)
        ),
        _ => false,
    }
}

/// Whether the type is `stream<bytes>` and nothing less.
fn is_raw(types: &Types, ty: Ty) -> bool {
    match types.kind(types.resolve(ty)) {
        TyKind::Stream(item) => types.resolve(item) == Ty::BYTES,
        _ => false,
    }
}

/// What is known of the types that paths ask for.
///
/// An enum can have any number of cases and a table any number of columns, and
/// each route can have the same one in its path. So they are gone through once
/// for all routes, and not for each.
#[derive(Debug, Default)]
pub(super) struct OfPaths {
    /// Whether a segment can give a value, for each type without conditions.
    given: FxHashMap<Ty, bool>,
    /// Whether a column is `unique` by itself, for each table that was asked
    /// about.
    columns: FxHashMap<DefId, FxHashMap<Symbol, bool>>,
}

impl OfPaths {
    /// Whether a segment of a path can give a value of the type (§12.4(1)).
    /// It is always there, so a type with a `?` is not among them.
    pub(super) fn is_given(&mut self, types: &Types, ty: Ty) -> bool {
        let base = base(types, ty);
        let given = self.given.entry(base);
        *given.or_insert_with(|| is_of_path(types, base))
    }

    /// Whether the table, which is this definition, has a column with this
    /// name that is `unique` by itself (§12.4(2)).
    pub(super) fn is_unique(&mut self, def: DefId, table: &TableDecl, name: Symbol) -> bool {
        let columns = self.columns.entry(def).or_insert_with(|| {
            let columns = table.columns.iter();
            columns.map(|column| (column.name, column.unique)).collect()
        });
        columns.get(&name) == Some(&true)
    }
}

/// Whether a segment of a path can give a value of a type that has no
/// conditions of its own.
fn is_of_path(types: &Types, base: Ty) -> bool {
    match types.kind(base) {
        TyKind::Scalar(scalar) => matches!(scalar, Scalar::Str | Scalar::Int | Scalar::Date),
        TyKind::Id(_) => true,
        _ => types.is_plain_enum(base),
    }
}

/// Whether the type is `str` or a refinement of it (§12.2(2)).
pub(super) fn is_text(types: &Types, ty: Ty) -> bool {
    base(types, ty) == Ty::STR
}

/// Whether a parameter has the type `Socket`, wherever its value comes from.
pub(super) fn is_socket(program: &Program, param: &RouteParam) -> bool {
    is_library_type(program, short(&program.types, param.ty.ty), "Socket")
}

/// The way out if no request can give a parameter of the type `ty` a value,
/// because of the type `cause`, which is in it or all of it.
pub(super) fn way_out(program: &Program, ty: Ty, cause: Ty) -> WayOut {
    let types = &program.types;
    let is_handle = |ty| is_raw(types, ty) || is_library_type(program, ty, "LinkToken");
    if types.is_nullable(ty) && is_handle(types.without_null(short(types, ty))) {
        WayOut::Present
    } else if types.row_table(cause).is_some() {
        WayOut::Id
    } else if is_library_type(program, cause, "Upload") {
        WayOut::Record
    } else if is_handle(cause) || is_library_type(program, cause, "Socket") {
        WayOut::Alone
    } else {
        WayOut::Data
    }
}
