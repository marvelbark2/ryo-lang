//! What a node throws by itself, apart from what it calls (§9.8(2)).

use super::flow::step;
use super::known::{ErrorTypes, LibraryErrors, Written};
use crate::calls::acts::is_library_type;
use crate::calls::{Calls, Holds};
use crate::hir::{
    Arg, ArgParam, ArgValue, Body, BodyId, BodyOwner, Callee, DefKind, ExprKind, Node, Origin,
    Otherwise, StmtKind, Subject,
};
use crate::ty::{ColumnKind, DefId, Scalar, TableKey, Ty, TyKind, Types};
use crate::web::routes::origin;
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::Symbol;

/// Finds them. It is kept for all bodies, since it remembers what it has found
/// out about a table.
pub(super) struct Leaves<'c, 'p> {
    calls: &'c Calls<'p>,
    errors: &'c ErrorTypes,
    library: &'c LibraryErrors,
    /// Whether a type holds a text or something with texts, of which the
    /// database takes not every one.
    holds_text: Box<dyn FnMut(Ty) -> bool + 'p>,
    /// Whether a table has something that must be unique.
    unique: FxHashMap<DefId, bool>,
    /// What of the values of a table may be refused.
    refusals: FxHashMap<DefId, Refusals>,
    /// Whether a value of this type gives the table one that may be refused.
    refused: FxHashMap<(DefId, Ty), bool>,
}

impl<'c, 'p> Leaves<'c, 'p> {
    pub(super) fn new(
        calls: &'c Calls<'p>,
        errors: &'c ErrorTypes,
        library: &'c LibraryErrors,
    ) -> Leaves<'c, 'p> {
        let mut holds = Holds::new(&calls.program().types, |kind| {
            matches!(
                kind,
                TyKind::Scalar(Scalar::Str | Scalar::Secret | Scalar::Json)
            )
        });
        Leaves {
            calls,
            errors,
            library,
            holds_text: Box::new(move |ty| holds.ask(ty)),
            unique: FxHashMap::default(),
            refusals: FxHashMap::default(),
            refused: FxHashMap::default(),
        }
    }

    fn types(&self) -> &'p Types {
        &self.calls.program().types
    }

    /// Calls `throw` with the errors of a node. Every other node throws nothing:
    /// what goes wrong there is a fault (§9.3(1)), or somebody else throws it.
    pub(super) fn of_node(&mut self, body: &Body, node: Node, throw: &mut dyn FnMut(u32)) {
        let mut written = |operand| match Written::of(self.calls.program(), body, operand) {
            Written::Declared(def) => throw(self.errors.number(def)),
            Written::Any => throw(self.errors.any()),
            Written::Nothing => {}
        };
        match node {
            Node::Expr(id) => match &body.expr(id).kind {
                ExprKind::Throw(operand) => written(*operand),
                ExprKind::Call(call) | ExprKind::Update { call, .. } => {
                    if matches!(call.callee, Callee::Parse(_)) {
                        self.library.invalid.into_iter().for_each(throw);
                    }
                }
                ExprKind::Operation {
                    subject,
                    name,
                    args,
                    ..
                } => {
                    let name = self.types().text(name.symbol);
                    self.operation(body, *subject, name, args, throw);
                }
                _ => {}
            },
            Node::Stmt(id) => {
                let StmtKind::Require { otherwise, .. } = &body.stmt(id).kind else {
                    return;
                };
                match otherwise {
                    Otherwise::Error(operand) => written(*operand),
                    Otherwise::Bare => self.library.forbidden.into_iter().for_each(throw),
                    Otherwise::Message(_) => self.library.invalid.into_iter().for_each(throw),
                }
            }
            Node::Pat(_) | Node::Lambda(_) => {}
        }
    }

    /// Calls `throw` with what is thrown when the values of the parameters of a
    /// route are found (§12.4). Nothing for any other body.
    pub(super) fn of_params(&self, id: BodyId, throw: &mut dyn FnMut(u32)) {
        let program = self.calls.program();
        let BodyOwner::Def(def) = program.body(id).owner else {
            return;
        };
        let DefKind::Route(route) = &program.def(def).kind else {
            return;
        };
        let library = self.library;
        for n in 0..route.params.len() {
            // The path may be gone through as a whole.
            step(1 + route.path.segments.len());
            // Asked of the header, since the slot for it may not be filled yet.
            let more = match origin::of_param(program, route, n) {
                Origin::Connection => continue,
                Origin::LinkToken => [library.forbidden, None],
                Origin::RecordBody | Origin::JsonBody => {
                    [library.bad_request, library.unsupported_media]
                }
                Origin::Path
                | Origin::PathRest
                | Origin::PathRow(_)
                | Origin::QueryRow
                | Origin::RecordQuery
                | Origin::RawBody
                | Origin::QueryKey => [None, None],
            };
            let all = [library.invalid, library.not_found].into_iter().chain(more);
            all.flatten().for_each(&mut *throw);
        }
    }

    /// An operation on a table, a query, a row or an `sql` literal, told apart as
    /// [`crate::calls`] does.
    fn operation(
        &mut self,
        body: &Body,
        subject: Subject,
        name: &str,
        args: &[Arg],
        throw: &mut dyn FnMut(u32),
    ) {
        let types = self.types();
        let (table, is_row) = match subject {
            Subject::Markup => return,
            Subject::Table { def, .. } => (Some(def), false),
            Subject::Value(value) => {
                let ty = types.without_null(body.expr(value).ty);
                if is_library_type(self.calls.program(), ty, "Sql") {
                    if name == "one" {
                        self.library.not_found.into_iter().for_each(throw);
                    }
                    return;
                }
                match types.kind(types.resolve(ty)) {
                    TyKind::Query(item) => (types.row_table(item), false),
                    _ => (types.row_table(ty), true),
                }
            }
        };
        let LibraryErrors {
            conflict,
            invalid,
            not_found,
            ..
        } = *self.library;
        let mut add = |error: Option<u32>, is_thrown: bool| {
            error
                .filter(|_| is_thrown)
                .into_iter()
                .for_each(&mut *throw);
        };
        match name {
            "get" | "one" => return add(not_found, true),
            "page" => {
                return add(
                    invalid,
                    args.iter()
                        .enumerate()
                        .any(|(n, arg)| self.is_after(n, arg)),
                );
            }
            _ => {}
        }
        // Of a table that is not known nothing is said here.
        let Some((table, decl)) = table.and_then(|table| Some((table, types.table(table)?))) else {
            return;
        };
        match (name, subject) {
            ("id", Subject::Table { .. }) => add(invalid, decl.key == TableKey::Generated),
            ("update" | "delete", _) => {
                add(not_found, is_row);
                if name == "delete" {
                    add(conflict, self.calls.deletion(table).is_restricted);
                } else {
                    add(conflict, self.has_unique(table));
                    add(invalid, self.can_refuse(table, body, args, true));
                }
            }
            ("insert" | "insert_many" | "upsert", _) => {
                add(conflict, self.has_unique(table));
                add(invalid, self.can_refuse(table, body, args, false));
            }
            _ => {}
        }
    }

    /// Whether an argument of `page` is `after`: by its label, or because it is
    /// the first.
    fn is_after(&self, place: usize, arg: &Arg) -> bool {
        let label = match arg.param {
            ArgParam::Label(label) => Some(label),
            _ => arg.label.map(|label| label.symbol),
        };
        label.map_or(place == 0, |label| self.types().text(label) == "after")
    }

    fn has_unique(&mut self, table: DefId) -> bool {
        let types = self.types();
        *self.unique.entry(table).or_insert_with(|| {
            types.table(table).is_some_and(|decl| {
                decl.key != TableKey::Generated
                    || !decl.uniques.is_empty()
                    || decl.columns.iter().any(|column| column.unique)
            })
        })
    }

    /// Whether the database, or a condition of the table, may refuse the row
    /// that an operation makes of its first argument.
    fn can_refuse(&mut self, table: DefId, body: &Body, args: &[Arg], is_change: bool) -> bool {
        let types = self.types();
        self.note_refusals(table);
        let refusals = &self.refusals[&table];
        let always = match is_change {
            true => refusals.of_a_change,
            false => refusals.of_a_new_row,
        };
        let Some(&Arg {
            value: ArgValue::Expr(value),
            ..
        }) = args.first()
        else {
            return always;
        };
        let ty = types.base(body.expr(value).ty);
        let row = match types.kind(ty) {
            TyKind::List(element) => element,
            _ => ty,
        };
        always
            || *self.refused.entry((table, row)).or_insert_with(|| {
                let fields = types.fields(row).unwrap_or_default();
                step(fields.len());
                let mut names = fields.iter().map(|field| field.name);
                names.any(|name| refusals.of_columns.contains(&name))
            })
    }

    /// Finds out once for each table what about it may be refused, so that a write
    /// costs what it gives and not what the table has.
    fn note_refusals(&mut self, table: DefId) {
        if self.refusals.contains_key(&table) {
            return;
        }
        let mut found = Refusals::default();
        if let Some(decl) = self.types().table(table) {
            found.of_a_change = !decl.invariants.is_empty();
            found.of_a_new_row = found.of_a_change;
            step(decl.columns.len());
            for column in &decl.columns {
                if matches!(column.kind, ColumnKind::ToOne { .. }) || (self.holds_text)(column.ty) {
                    found.of_columns.insert(column.name);
                    found.of_a_new_row |= column.default.is_some();
                }
            }
        }
        self.refusals.insert(table, found);
    }
}

/// What of the values that a table takes may be refused.
#[derive(Default)]
struct Refusals {
    /// Whether a change of a row may be, whatever it gives.
    of_a_change: bool,
    /// Whether a new row may be, for what it leaves out has its default.
    of_a_new_row: bool,
    /// The columns whose value may be.
    of_columns: FxHashSet<Symbol>,
}
