//! The errors of a program by numbers, and those of the library that the
//! language itself throws.

use super::MAX_ERROR_TYPES;
use super::flow::step;
use crate::calls::library::library_def;
use crate::hir::{Body, Conversion, DefKind, ErrorSet, ExprId, ExprKind, Parent, Program};
use crate::ty::{DefId, TyKind};
use rustc_hash::FxHashMap;

/// The first error type that a program may not declare, for it has
/// [`MAX_ERROR_TYPES`] before it.
pub(super) fn first_too_many(program: &Program) -> Option<DefId> {
    step(program.defs().len());
    let mut declared = program
        .defs()
        .iter()
        .filter(|(_, def)| matches!(def.kind, DefKind::Error(_)))
        .filter(|(_, def)| !matches!(def.parent, Parent::Library(_)));
    declared.nth(MAX_ERROR_TYPES).map(|(id, _)| id)
}

/// The error types of a program, numbered in the order of their ids. The number
/// after the last is that of *any*, which stands for what is not known (§9.8),
/// and also for every type that does not fit.
#[derive(Debug)]
pub(super) struct ErrorTypes {
    ids: Vec<DefId>,
    numbers: FxHashMap<DefId, u32>,
}

impl ErrorTypes {
    pub(super) fn of(program: &Program) -> ErrorTypes {
        let too_many = first_too_many(program);
        let is_library = |id| matches!(program.def(id).parent, Parent::Library(_));
        step(program.defs().len());
        let errors = program.defs().iter();
        let ids: Vec<DefId> = errors
            .filter(|(_, def)| matches!(def.kind, DefKind::Error(_)))
            .map(|(id, _)| id)
            .filter(|&id| is_library(id) || too_many.is_none_or(|first| id < first))
            .collect();
        let numbers = (0..).zip(&ids).map(|(n, &id)| (id, n)).collect();
        ErrorTypes { ids, numbers }
    }

    /// The number of *any*.
    pub(super) fn any(&self) -> u32 {
        u32::try_from(self.ids.len()).expect("definitions are numbered by `u32`")
    }

    pub(super) fn number(&self, error: DefId) -> u32 {
        self.numbers.get(&error).copied().unwrap_or(self.any())
    }

    /// The set of the errors with these numbers.
    pub(super) fn set(&self, numbers: &[u32]) -> ErrorSet {
        let errors = numbers.iter().filter_map(|&n| self.ids.get(n as usize));
        ErrorSet::of(errors.copied(), numbers.contains(&self.any()))
    }
}

/// What a `throw` throws, or a `require` with an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Written {
    /// An error of this type.
    Declared(DefId),
    /// An `Error`, of which nobody knows the type.
    Any,
    /// Nothing: the operand does not end, or has been refused.
    Nothing,
}

impl Written {
    /// By the type of the operand, before it becomes an `Error`: what is thrown
    /// keeps the type of its declared error, and at most that conversion is
    /// around it. The verifier has seen that the type is an error or `Error`. One
    /// that is neither counts as *any*, so that nothing is left out.
    pub(super) fn of(program: &Program, body: &Body, operand: ExprId) -> Written {
        let types = &program.types;
        let mut expr = body.expr(operand);
        if let ExprKind::Convert {
            operand,
            conversion: Conversion::ToError,
        } = expr.kind
        {
            expr = body.expr(operand);
        }
        match types.kind(types.base(expr.ty)) {
            TyKind::Never | TyKind::Error => Written::Nothing,
            TyKind::Declared(def, _) if matches!(program.def(def).kind, DefKind::Error(_)) => {
                Written::Declared(def)
            }
            _ => Written::Any,
        }
    }
}

/// The errors of the library that a construct throws by itself, by their
/// numbers. `None` for one that the program does not have, which adds nothing.
#[derive(Debug)]
pub(super) struct LibraryErrors {
    pub(super) bad_request: Option<u32>,
    pub(super) conflict: Option<u32>,
    pub(super) forbidden: Option<u32>,
    pub(super) invalid: Option<u32>,
    pub(super) not_found: Option<u32>,
    pub(super) overflow: Option<u32>,
    pub(super) timeout: Option<u32>,
    pub(super) unsupported_media: Option<u32>,
    pub(super) upstream: Option<u32>,
}

impl LibraryErrors {
    pub(super) fn of(program: &Program, errors: &ErrorTypes) -> LibraryErrors {
        // An error of the application with the same name is another one.
        let named = |name| library_def(program, name).map(|def| errors.number(def));
        LibraryErrors {
            bad_request: named("BadRequest"),
            conflict: named("Conflict"),
            forbidden: named("Forbidden"),
            invalid: named("Invalid"),
            not_found: named("NotFound"),
            overflow: named("Overflow"),
            timeout: named("Timeout"),
            unsupported_media: named("UnsupportedMediaType"),
            upstream: named("Upstream"),
        }
    }
}
