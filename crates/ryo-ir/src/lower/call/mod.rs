//! Functions, and what calls them.
//!
//! | Module | Has |
//! |---|---|
//! | [`program`] | the whole program: `lower`, `functions`, `close` |
//! | `types` | the types of the program as an image has them |
//! | `unit` | one function: its name, its signature, its beginning and end |
//! | `function` | calls of functions of the program, and defaults |
//! | `value` | function values, and `parallel` |
//! | `library` | calls of the library |
//! | `update` | calls that change a variable (form 6) |
//! | `parse` | `T.parse(text)` |
//! | `result` | what becomes a response (§13.1) |
//!
//! # The order in a call
//!
//! §7.1(2) has it. `Call::args` stands in that order, and so does
//! `Call::defaults` behind it; only the instruction has the values as the callee
//! declares them. All are borrowed for the call, but for the receiver of a call
//! that changes it: so what is a temporary is released when the call is over.
//!
//! # Forms
//!
//! A function of the program has the form that its body says
//! (`Slots::can_wait`), and is called in it. Whether a call of the library can
//! wait is asked of [`can_wait`](ryo_sema::effects::can_wait), for the node.
//! What runs behind a function value is not known where it is called, so that
//! waits always.
//!
//! ## Alternatives rejected
//!
//! - **Arguments that are moved into the callee**: a caller with a name for the
//!   value would have to count it for every call, and a callee that only reads it
//!   would have to release it.
//! - **Defaults inside the callee**, which would be told what it was not given:
//!   the values are evaluated after the arguments all the same, and each
//!   function would need a second way in.

pub(in crate::lower) mod function;
pub(in crate::lower) mod library;
pub(in crate::lower) mod parse;
pub mod program;
pub(in crate::lower) mod result;
pub(in crate::lower) mod types;
pub(in crate::lower) mod unit;
pub(in crate::lower) mod update;
pub(in crate::lower) mod value;

pub use program::{LowerError, close, functions, lower};

use super::expr::plain::{case_constant, operands, text_of};
use super::expr::record;
use super::expr::work::Fx;
use super::fail::Savepoints;
use super::{Cx, Lowering, Value};
use crate::image::{ConstValue, Constant};
use crate::lir::abi::NativeDecl;
use crate::lir::builder::FuncBuilder;
use crate::lir::func::Pos;
use crate::lir::id::{
    ConstId, ContextId, FieldId, FuncId, LetId, NativeId, PatternId, SourceId, TypeId,
};
use crate::lir::inst::Inst;
use crate::lir::rules::Env;
use crate::lir::ty::{Ret, TyRef};
use crate::lir::wire::List;
use ryo_base::{Encoding, Span};
use ryo_sema::calls::library::library_def;
use ryo_sema::hir::{ArgValue, Call, Callee, ContextRef, ExprId};
use ryo_sema::ty::{DefId, EntryRef, Ty};
use std::collections::HashMap;

/// What lowering has made for the whole program.
#[derive(Debug, Default)]
pub struct Made<'a, 'p> {
    pub(in crate::lower) types: types::TypeMap,
    /// The places of the fields of a type that has many of them.
    fields: HashMap<TypeId, HashMap<Box<str>, FieldId>>,
    /// The files, by their place among the sources.
    files: Vec<SourceId>,
    patterns: HashMap<Box<str>, PatternId>,
    natives: HashMap<NativeDecl, NativeId>,
    /// The top-level `let`s.
    pub(in crate::lower) lets: HashMap<DefId, (LetId, TyRef)>,
    contexts: HashMap<ContextRef, (ContextId, TyRef)>,
    /// The constants for functions that are used as values.
    values: HashMap<value::Key, (ConstId, TypeId)>,
    /// What stands for functions of the library that the program has no body of.
    stubs: HashMap<(EntryRef, Box<[TyRef]>, Ret), FuncId>,
    /// What `parse` and `require` throw, once somebody has asked.
    invalid: Option<parse::Invalid>,
    /// Which `catch` is a savepoint, once somebody has asked.
    pub(in crate::lower) savepoints: Option<Box<Savepoints<'a, 'p>>>,
    /// The functions for them, until all others are lowered.
    added: Vec<(FuncId, FuncBuilder)>,
    /// The functions that run a plan, until the plans are written.
    waiting: Vec<(FuncId, FuncBuilder)>,
    /// The functions that were dropped, for something that is not lowered yet.
    dropped: Vec<FuncId>,
}

impl Made<'_, '_> {
    /// The functions that have no body, since something in them is among what is
    /// [`missing`](Lowering::missing), in the order of their numbers.
    pub fn dropped(&self) -> &[FuncId] {
        &self.dropped
    }
}

impl Lowering<'_, '_> {
    /// Where a span begins.
    pub(in crate::lower) fn position(&self, span: Span) -> Pos {
        let file = self.sources.file(span.file);
        let at = file.position(span.range.start(), Encoding::Utf32);
        // The spans of a program are in its files.
        let at = at.unwrap_or_default();
        let file = self.made.files.get(span.file.index());
        Pos::new(file.copied().unwrap_or(SourceId(0)), at.line, at.column)
    }

    /// The constant for a text.
    pub(in crate::lower) fn str_const(&mut self, text: &str) -> ConstId {
        let value = ConstValue::Str(text.into());
        self.image.add_constant(Constant::new(TypeId::STR, value))
    }

    /// The place of a field in a type that is there.
    pub(in crate::lower) fn field_named(&mut self, ty: TypeId, name: &str) -> Option<FieldId> {
        // How many are looked through each time.
        const FEW: usize = 16;
        let fields = self.image.types().fields(ty).iter();
        if fields.len() <= FEW {
            let mut found = (0..).map(FieldId).zip(fields);
            return found.find_map(|(id, field)| (&*field.name == name).then_some(id));
        }
        let known = self.made.fields.entry(ty).or_insert_with(|| {
            let names = fields.map(|field| field.name.clone());
            names.zip((0..).map(FieldId)).collect()
        });
        known.get(name).copied()
    }

    /// The pattern with this text.
    pub(in crate::lower) fn pattern(&mut self, text: &str) -> PatternId {
        if let Some(&known) = self.made.patterns.get(text) {
            return known;
        }
        let pattern = self.image.add_pattern(text);
        self.made.patterns.insert(text.into(), pattern);
        pattern
    }

    /// A context. `req` is added when it is first asked for.
    pub(in crate::lower) fn context(&mut self, context: ContextRef) -> Option<(ContextId, TyRef)> {
        if let Some(&known) = self.made.contexts.get(&context) {
            return Some(known);
        }
        let ContextRef::Request = context else {
            return None;
        };
        let def = library_def(self.calls.program(), "Request")?;
        let ty = self.nominal_type(def)?;
        let known = (self.image.add_context("req", ty, None), ty);
        self.made.contexts.insert(context, known);
        Some(known)
    }

    fn native(&mut self, decl: NativeDecl) -> NativeId {
        if let Some(&known) = self.made.natives.get(&decl) {
            return known;
        }
        let native = self.image.add_native(decl.clone());
        self.made.natives.insert(decl, native);
        native
    }
}

/// A call.
pub(in crate::lower) async fn call<'p>(
    f: Fx<'_, '_, '_, '_, 'p>,
    expr: ExprId,
    call: &'p Call,
) -> Value {
    match &call.callee {
        Callee::Function { def, type_args } => {
            function::function(f, expr, call, *def, type_args).await
        }
        Callee::Job(def) => function::function(f, expr, call, *def, &[]).await,
        Callee::Library { .. } => library::library(f, expr, call).await,
        Callee::ClientFn(_) => {
            let span = f.body().expr(expr).span;
            f.cx().lacks("data", span)
        }
        Callee::Value(function) => value::call(f, expr, call, *function).await,
        Callee::Record(ty) => record::constructor(f, expr, call, *ty, None).await,
        Callee::Case(case) => {
            let ty = f.body().expr(expr).ty;
            record::constructor(f, expr, call, ty, Some(*case)).await
        }
        Callee::Error(_) => {
            let ty = f.body().expr(expr).ty;
            record::constructor(f, expr, call, ty, None).await
        }
        Callee::Convert => convert(f, expr, call).await,
        Callee::Parse(ty) => parse::parse(f, expr, call, *ty).await,
        Callee::Cases(ty) => cases(&mut f.cx(), expr, *ty),
    }
}

/// The only argument of a call that has one.
fn only(call: &Call) -> Option<ExprId> {
    match call.args[..] {
        [ref arg] => match arg.value {
            ArgValue::Expr(value) => Some(value),
            ArgValue::Type(_) | ArgValue::Job { .. } => None,
        },
        _ => None,
    }
}

/// `int(x)`, `decimal(x)`, `float(x)` and `str(x)` (§5.13(3)).
async fn convert(f: Fx<'_, '_, '_, '_, '_>, expr: ExprId, call: &Call) -> Value {
    let mark = f.cx().mark();
    let Some(operand) = only(call) else {
        return f.cx().defect("a conversion without a value");
    };
    let a = operands(f, &[operand]).await?[0];
    let mut cx = f.cx();
    let cx = &mut **cx;
    let (from, to, span) = {
        let node = cx.body.expr(expr);
        (cx.body.expr(operand).ty, node.ty, node.span)
    };
    let to = cx.ty(to)?;
    if to.ty == TypeId::STR {
        let dst = cx.owned(to);
        let part = text_of(cx, a, from);
        let parts = List::of(std::slice::from_ref(&part));
        cx.emit_at(span, Inst::TextBuild { dst, parts });
        return cx.finish(mark, dst);
    }
    let given = cx.type_of_reg(a).ty;
    if given == to.ty {
        return Some(a);
    }
    let dst = cx.plain(to);
    let inst = match (given, to.ty) {
        (TypeId::INT, TypeId::DECIMAL) => Inst::IntToDec { dst, a },
        (TypeId::INT, TypeId::FLOAT) => Inst::IntToFloat { dst, a },
        (TypeId::DECIMAL, TypeId::INT) => Inst::DecToInt { dst, a },
        (TypeId::DECIMAL, TypeId::FLOAT) => Inst::DecToFloat { dst, a },
        (TypeId::FLOAT, TypeId::INT) => Inst::FloatToInt { dst, a },
        (TypeId::FLOAT, TypeId::DECIMAL) => Inst::FloatToDec { dst, a },
        _ => return cx.defect("a conversion that is not among those of numbers"),
    };
    cx.emit_at(span, inst);
    cx.finish(mark, dst)
}

/// `E.cases()`: a constant list.
fn cases(cx: &mut Cx<'_, '_, '_>, expr: ExprId, of: Ty) -> Value {
    let list = cx.ty(cx.body.expr(expr).ty)?;
    let count = cx.whole.calls.program().types.cases(of);
    let count = count.map_or(0, |cases| cases.len() as u32);
    let ty = cx.ty(of)?;
    let mut items = Vec::with_capacity(count as usize);
    for case in 0..count {
        items.push(case_constant(cx, ty.ty, case)?);
    }
    let value = cx.constant_of(list, ConstValue::List(items.into()));
    Some(cx.constant(value, list))
}
