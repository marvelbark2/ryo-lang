//! The whole program.
//!
//! [`functions`] first declares every function, then lowers them, in the order
//! of their bodies. [`close`] writes the plans and finishes the functions that
//! run one. Between the two, others add the plans of what the program offers:
//! they need the functions, and the plans go into the image only once.
//!
//! # What is made
//!
//! | Of the program | Is |
//! |---|---|
//! | each body, each instance of a generic function | a function |
//! | each lambda | a function that takes its function object first |
//! | an invariant | a function that takes the value and gives a `bool` |
//! | a function that is used as a value | another one, which can wait (`super::value`) |
//! | a `let`, a context | an entry of the image, with its function |
//!
//! Not all bodies have one. A policy and the scope of a relation become part of
//! statements. A default whose type still names a type parameter is put in place
//! where it is wanted (`super::function`).
//!
//! *Interim:* the conditions of a table are invariants of its row, each with its
//! function. Nothing calls them here: that is for what writes a row.
//!
//! # What is dropped
//!
//! A function in which a value, or the end of a block, is missing because nobody
//! lowers it yet is declared and has no body. What is missing is noted in
//! [`Lowering::missing`], and there is no image then.
//!
//! # What is refused
//!
//! A program that breaks what the checker promises ends in a [`LowerError`]. A
//! body without a function, a `let` without a place in the order and a type that
//! no checked program has are found here, whether something names them or not.
//!
//! ## Alternatives rejected
//!
//! - **Only what can be reached from a route**: what a program offers is found
//!   by those who make the plans, after the functions.
//! - **Lowering a function when it is first called**: the numbers would follow
//!   the calls, and one change in a body would move all that comes after.

use super::super::{Lowering, Missing};
use super::Made;
use super::unit::kind_of;
use crate::image::{ImageBuilder, ImageErrorKind, PartError, Section};
use crate::lir::builder::BuildError;
use crate::lir::ty::TyRef;
use ryo_base::SourceDb;
use ryo_plan::plans::Plans;
use ryo_sema::calls::{Calls, Unit};
use ryo_sema::hir::{Body, BodyId, BodyKind, BodyOwner, ContextRef, DefKind};
use std::collections::HashMap;
use std::error::Error;
use std::fmt;

/// Why a program could not be lowered. It is a defect of lowering, or of what
/// was handed to it, and never something that a program did wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LowerError {
    /// A function breaks a rule.
    Build(BuildError),
    /// Something else does that goes into the image.
    Part(PartError),
}

impl fmt::Display for LowerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LowerError::Build(e) => e.fmt(f),
            LowerError::Part(e) => e.fmt(f),
        }
    }
}

impl Error for LowerError {}

impl From<BuildError> for LowerError {
    fn from(e: BuildError) -> LowerError {
        LowerError::Build(e)
    }
}

impl From<PartError> for LowerError {
    fn from(e: PartError) -> LowerError {
        LowerError::Part(e)
    }
}

/// Lowers a checked program into an image. Gives back what is not lowered yet:
/// if that is nothing, the image is whole but for its surface.
///
/// # Errors
///
/// If a function or a plan breaks a rule of the image.
pub fn lower(
    calls: &Calls<'_>,
    sources: &SourceDb,
    image: &mut ImageBuilder,
) -> Result<Vec<Missing>, LowerError> {
    let mut whole = Lowering {
        calls,
        image,
        funcs: HashMap::new(),
        sources,
        plans: Plans::new(),
        codecs: HashMap::new(),
        statements: HashMap::new(),
        missing: Vec::new(),
        made: Made::default(),
    };
    functions(&mut whole)?;
    close(&mut whole)?;
    Ok(whole.missing)
}

/// Declares every function of the program and lowers it, with the `let`s and the
/// contexts. A function that runs a plan is finished by [`close`].
///
/// # Errors
///
/// If a function breaks a rule of the image.
pub fn functions(whole: &mut Lowering<'_, '_>) -> Result<(), LowerError> {
    let program = whole.calls.program();
    for file in whole.sources.iter() {
        let file = whole.image.add_file(file.name());
        whole.made.files.push(file);
    }
    let mut bodies = Vec::with_capacity(program.bodies().len());
    for (id, body) in program.bodies().iter() {
        if kind_of(body.kind).is_none() {
            whole.missing.push(Missing {
                what: "data",
                span: body.span,
            });
        } else if !is_put_in_place(whole, body) {
            whole.declare(id);
            bodies.push(id);
        }
    }
    contexts(whole);
    lets(whole)?;
    for id in bodies {
        whole.body(id)?;
    }
    for (func, code) in std::mem::take(&mut whole.made.added) {
        let code = code.finish(&*whole.image)?;
        whole.image.define(func, code);
    }
    match whole.made.types.strange {
        None => Ok(()),
        Some(what) => Err(LowerError::Part(PartError {
            section: Section::Types,
            entry: 0,
            kind: ImageErrorKind::Structure(what),
        })),
    }
}

/// Writes the plans, and finishes the functions that run one. After it no plan
/// can be added.
///
/// # Errors
///
/// If a plan or a function breaks a rule of the image, or if the image has plans
/// already.
pub fn close(whole: &mut Lowering<'_, '_>) -> Result<(), LowerError> {
    crate::plan::write(&whole.plans, whole.image)?;
    for (func, code) in std::mem::take(&mut whole.made.waiting) {
        let code = code.finish(&*whole.image)?;
        whole.image.define(func, code);
    }
    Ok(())
}

/// Whether a body is a default whose type is that of a type parameter.
fn is_put_in_place(whole: &Lowering<'_, '_>, body: &Body) -> bool {
    let types = &whole.calls.program().types;
    body.kind == BodyKind::Default
        && body
            .exprs()
            .iter()
            .any(|(_, node)| types.has_param(node.ty))
}

/// The type of what the function of a body gives.
fn result_of(whole: &mut Lowering<'_, '_>, id: BodyId) -> Option<TyRef> {
    let result = whole.calls.program().body(id).result;
    whole.value_type(result)
}

fn contexts(whole: &mut Lowering<'_, '_>) {
    let program = whole.calls.program();
    for (def, node) in program.defs().iter() {
        let DefKind::Context(_) = node.kind else {
            continue;
        };
        let Some(body) = program.body_of(BodyOwner::Def(def), &[]) else {
            continue;
        };
        let func = whole.funcs.get(&Unit::Body(body)).copied();
        if let Some(ty) = result_of(whole, body) {
            let name = whole.name_of(def);
            let context = whole.image.add_context(name, ty, func);
            let key = ContextRef::Def(def);
            whole.made.contexts.insert(key, (context, ty));
        }
    }
}

fn lets(whole: &mut Lowering<'_, '_>) -> Result<(), PartError> {
    let program = whole.calls.program();
    let mut found = Vec::new();
    for (def, node) in program.defs().iter() {
        if let DefKind::Let(node) = &node.kind {
            // They are evaluated in the order of the image.
            let Some(order) = node.order else {
                return Err(PartError {
                    section: Section::Lets,
                    entry: found.len() as u32,
                    kind: ImageErrorKind::Structure("a `let` without its place in the order"),
                });
            };
            found.push((order, def));
        }
    }
    found.sort_unstable();
    for (_, def) in found {
        let Some(body) = program.body_of(BodyOwner::Def(def), &[]) else {
            continue;
        };
        let func = whole.funcs.get(&Unit::Body(body)).copied();
        if let (Some(func), Some(ty)) = (func, result_of(whole, body)) {
            let name = whole.name_of(def);
            let id = whole.image.add_let(name, ty, func);
            whole.made.lets.insert(def, (id, ty));
        }
    }
    Ok(())
}
