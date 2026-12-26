//! One function: that of a body or of a lambda.
//!
//! # The end of a function
//!
//! The names of its outermost block are still there when it has its result, since
//! deferred code may use them. So the result goes into a register that nobody
//! writes any more, then what was deferred runs, then everything else is
//! released. A name that ends here gives its count away, if no deferred code
//! knows it.
//!
//! All `return`s of a function end in one block ([`crate::lower::flow`]), and
//! what falls out of its end in another.
//!
//! # A lambda
//!
//! It is called with its function object, from which it reads what it captured,
//! first of all. That is borrowed: whoever calls the function has the object as
//! long as the call lasts.
//!
//! One that stands in an invariant can name the fields of the record. The object
//! then holds the record as well, behind what is captured, and so does that of
//! each lambda around it.
//!
//! ## Alternatives rejected
//!
//! - **One block for the end of the function too**, with the `return`s: the
//!   result would be copied into the register that they share, in every function.
//! - **Reading what was captured where it is used**: in a loop, that is a load
//!   for each round.

use super::super::expr::facts::Facts;
use super::super::expr::{State, value};
use super::super::{Cx, Lowering, Value, fail};
use super::program::LowerError;
use crate::image::{ImageErrorKind, PartError, Section};
use crate::lir::builder::FuncBuilder;
use crate::lir::func::{FuncKind, Param, Signature};
use crate::lir::id::{FieldId, FuncId, Reg, TypeId};
use crate::lir::rules::Env;
use crate::lir::ty::{FieldDecl, Kind, Ret, TyRef};
use crate::lower::expr::Mark;
use ryo_base::Span;
use ryo_sema::calls::Unit;
use ryo_sema::hir::{
    Body, BodyId, BodyKind, BodyOwner, ExprId, ExprKind, Id as _, Lambda, LambdaId, Node, WalkEvent,
};
use ryo_sema::ty::Ty;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The field of the object of a lambda in an invariant that holds the record. No
/// local has this name.
const RECORD: &str = "the record";

/// What a body is to the runtime. `None` for one that the statements are made
/// from.
pub(super) const fn kind_of(kind: BodyKind) -> Option<FuncKind> {
    Some(match kind {
        BodyKind::Function => FuncKind::Function,
        BodyKind::Route | BodyKind::Job | BodyKind::Handler | BodyKind::Test | BodyKind::Guard => {
            FuncKind::Entry
        }
        BodyKind::Context => FuncKind::Context,
        BodyKind::Let | BodyKind::Option => FuncKind::Let,
        BodyKind::Default | BodyKind::Invariant => FuncKind::Added,
        BodyKind::Scope | BodyKind::Policy => return None,
    })
}

impl<'p> Lowering<'_, 'p> {
    /// The name of a body: that of what it belongs to, with its type arguments.
    fn name_of_body(&self, body: &Body) -> String {
        let types = &self.calls.program().types;
        let name = match body.owner {
            BodyOwner::Def(def) => self.name_of(def),
            BodyOwner::Site(site) => self.name_of_site(site),
            BodyOwner::EntryDefault { entry, param } => {
                format!("{}.{param}", types.show_entry(entry))
            }
        };
        name + &self.name_of_args(&body.type_args)
    }

    /// Type arguments, as they are written behind a name. Nothing for none.
    pub(super) fn name_of_args(&self, args: &[Ty]) -> String {
        let types = &self.calls.program().types;
        let mut text = String::new();
        for &arg in args {
            text.push_str(if text.is_empty() { "<" } else { ", " });
            text.push_str(&types.show(arg).to_string());
        }
        if !text.is_empty() {
            text.push('>');
        }
        text
    }

    /// The name of the function of a body or a lambda.
    fn name_of_unit(&self, body: &Body, lambda: Option<LambdaId>) -> String {
        let name = self.name_of_body(body);
        match lambda {
            None => name,
            Some(_) if body.lambdas().len() == 1 => format!("{name}.lambda"),
            Some(lambda) => format!("{name}.lambda{}", lambda.index()),
        }
    }

    /// Declares the function of a body, and those of its lambdas.
    pub(super) fn declare(&mut self, id: BodyId) -> Option<()> {
        let program = self.calls.program();
        let body = program.body(id);
        let mut params = Vec::with_capacity(body.params.len());
        let mut record = None;
        if body.kind == BodyKind::Invariant {
            let BodyOwner::Site(site) = body.owner else {
                return None;
            };
            let owner = program.sites()[site].owner;
            record = self.type_of_record(owner, &body.type_args);
            params.push(record?);
        }
        let readers = record.map(|_| readers_of_record(body)).unwrap_or_default();
        for n in self.params_of(body) {
            params.extend(self.value_type(body.local(body.params[n]).ty));
        }
        let result = self.type_of(body.result);
        let waits = body.slots.can_wait;
        self.declare_as(Unit::Body(id), &params, result, waits);
        for (lambda, node) in body.lambdas().iter() {
            let types: Vec<Ty> = node.params.iter().map(|&p| body.local(p).ty).collect();
            let given: Vec<TyRef> = types.iter().filter_map(|&t| self.value_type(t)).collect();
            let result = self.type_of(node.result);
            let function = self.function_type(&given, result);
            let mut captures = Vec::with_capacity(node.captures.len());
            for &local in &node.captures {
                let local = body.local(local);
                captures.push(FieldDecl {
                    name: program.types.text(local.name).into(),
                    // A variable has a value (§5.2).
                    ty: self.value_type(local.ty)?,
                    optional: false,
                });
            }
            captures.extend(
                record
                    .filter(|_| readers.contains(&lambda))
                    .map(|ty| FieldDecl {
                        name: RECORD.into(),
                        ty,
                        optional: false,
                    }),
            );
            let name = self.name_of_unit(body, Some(lambda));
            let kind = Kind::Closure {
                function,
                captures: captures.into(),
            };
            let own = self.image.add_type(name, kind);
            let params: Vec<TyRef> = std::iter::once(TyRef::of(own)).chain(given).collect();
            let waits = node.slots.can_wait;
            self.declare_as(Unit::Lambda(id, lambda), &params, result, waits);
        }
        Some(())
    }

    /// Declares a function. One of which nobody knows whether it waits does.
    fn declare_as(&mut self, unit: Unit, params: &[TyRef], result: Ret, waits: Option<bool>) {
        let func = declare(self, params, result, waits.unwrap_or(true));
        self.funcs.insert(unit, func);
    }

    /// Lowers a body, and its lambdas.
    pub(super) fn body(&mut self, id: BodyId) -> Result<(), LowerError> {
        let body = self.calls.program().body(id);
        let facts = Rc::new(Facts::of(body));
        self.unit(id, None, &facts)?;
        for lambda in body.lambdas().ids() {
            self.unit(id, Some(lambda), &facts)?;
        }
        Ok(())
    }

    fn unit(
        &mut self,
        id: BodyId,
        lambda: Option<LambdaId>,
        facts: &Rc<Facts>,
    ) -> Result<(), LowerError> {
        let body: &'p Body = self.calls.program().body(id);
        let (unit, kind, root, span, result) = match lambda {
            None => {
                let kind = kind_of(body.kind);
                (Unit::Body(id), kind, body.root, body.span, body.result)
            }
            Some(lambda) => {
                let node = body.lambda(lambda);
                let unit = Unit::Lambda(id, lambda);
                let kind = Some(FuncKind::Lambda);
                (unit, kind, node.body, node.span, node.result)
            }
        };
        let func = self.funcs.get(&unit).copied();
        let signature = func.and_then(|func| self.image.signature(func).cloned());
        let (Some(func), Some(kind), Some(signature)) = (func, kind, signature) else {
            // Nobody may name it, so that nobody else would miss it.
            let what = ImageErrorKind::Structure("a body whose function was not declared");
            return Err(LowerError::Part(PartError {
                section: Section::Functions,
                entry: id.index() as u32,
                kind: what,
            }));
        };
        let name = self.name_of_unit(body, lambda);
        let returns = self.type_of(result).value();
        let place = self.position(span);
        let builder = FuncBuilder::new(&*self.image, name, kind, place, signature.clone());
        let mut state = State::default();
        state.whole = matches!(body.expr(root).kind, ExprKind::Block(_)).then_some(root);
        state.returns = returns;
        state.facts = Rc::clone(facts);
        let mut cx = Cx {
            whole: self,
            id,
            body,
            lambda,
            func: builder,
            locals: HashMap::new(),
            handler: None,
            defers: fail::Defers::default(),
            state,
        };
        cx.write(&signature, root, span);
        let Cx {
            func: code, state, ..
        } = cx;
        self.end(func, code, &state)
    }

    /// Puts a function into the image that is written, or aside if it needs
    /// something that is not there yet.
    fn end(&mut self, func: FuncId, code: FuncBuilder, state: &State) -> Result<(), LowerError> {
        if let Some(defect) = state.defect(func.0) {
            return Err(LowerError::Part(defect));
        }
        if state.lacks {
            self.made.dropped.push(func);
        } else if state.runs_plan {
            self.made.waiting.push((func, code));
        } else {
            let done = code.finish(&*self.image)?;
            self.image.define(func, done);
        }
        Ok(())
    }
}

/// The lambdas of an invariant in which a field of the record is named, be it in
/// a lambda inside.
fn readers_of_record(body: &Body) -> HashSet<LambdaId> {
    let mut readers = HashSet::new();
    let mut around = Vec::new();
    for event in body.walk() {
        match event {
            WalkEvent::Enter(Node::Lambda(lambda)) => around.push(lambda),
            WalkEvent::Leave(Node::Lambda(lambda)) => {
                around.pop();
                if readers.contains(&lambda) {
                    readers.extend(around.last());
                }
            }
            WalkEvent::Enter(Node::Expr(expr))
                if matches!(body.expr(expr).kind, ExprKind::OwnField(_)) =>
            {
                readers.extend(around.last());
            }
            WalkEvent::Enter(_) | WalkEvent::Leave(_) => {}
        }
    }
    readers
}

/// Declares a function that borrows its parameters.
pub(super) fn declare(
    whole: &mut Lowering<'_, '_>,
    params: &[TyRef],
    result: Ret,
    waits: bool,
) -> FuncId {
    let params: Vec<Param> = params.iter().map(|&ty| Param::borrowed(ty)).collect();
    let results = result.value().into_iter().collect::<Vec<TyRef>>();
    whole.image.declare(if waits {
        Signature::suspending(params, results)
    } else {
        Signature::direct(params, results)
    })
}

impl Cx<'_, '_, '_> {
    fn write(&mut self, signature: &Signature, root: ExprId, span: Span) {
        self.at(span);
        for (n, param) in (0..).zip(&signature.params) {
            let reg = self.func.param(n);
            self.known_as_param(reg, param.ty);
        }
        self.name_params();
        fail::begin(self);
        let value = value(self, root);
        self.end_with(value);
        if let Some(end) = self.state.end {
            self.func.start(end);
            let result = self.state.result;
            self.ret(result);
        }
    }

    /// Says where the parameters are, and what was captured.
    fn name_params(&mut self) {
        let body = self.body;
        let mut place = 0;
        if let Some(lambda) = self.lambda {
            let node = body.lambda(lambda);
            let own = self.func.param(0);
            place = 1;
            for (field, &local) in (0..).map(FieldId).zip(&node.captures) {
                let reg = self.field_of(own, field);
                // So that no `var` that begins with it takes the register over.
                self.hold(reg);
                self.locals.insert(local, reg);
            }
            if let Some(field) = self.record_in(self.type_of_reg(own).ty, node) {
                self.state.own = Some(self.field_of(own, field));
            }
            for &param in &node.params {
                if self.ty(body.local(param).ty).is_some() {
                    self.locals.insert(param, self.func.param(place));
                    place += 1;
                }
            }
            return;
        }
        if body.kind == BodyKind::Invariant {
            self.state.own = Some(self.func.param(0));
            place = 1;
        }
        for n in self.whole.params_of(body) {
            let param = body.params[n];
            if self.ty(body.local(param).ty).is_some() {
                self.locals.insert(param, self.func.param(place));
                place += 1;
            }
        }
    }

    /// The field for the record in the object of a lambda, whose type is given. Only
    /// one that names a field of the record has it.
    pub(super) fn record_in(&self, own: TypeId, node: &Lambda) -> Option<FieldId> {
        let place = node.captures.len();
        let fields = self.whole.image.types().fields(own);
        (fields.len() > place).then_some(FieldId(place as u32))
    }

    /// Leaves the function at its end, with the value of its body.
    fn end_with(&mut self, value: Value) {
        let bottom = Mark(None);
        let value = match (self.state.returns, value) {
            (Some(_), Some(value)) => Some(self.result(value)),
            // Whoever is called has no use for it.
            (None, Some(_)) | (_, None) => None,
        };
        fail::leave(self, value);
        self.settle(bottom);
        self.ret(value);
    }

    /// The register that is given back: that of the value itself, if it has a
    /// count and nobody writes it.
    fn result(&mut self, value: Reg) -> Reg {
        if !self.is_known_to_deferred(value) {
            return if self.is_counted(self.type_of_reg(value)) {
                self.given_away(value)
            } else {
                value
            };
        }
        if self.is_counted(self.type_of_reg(value)) {
            self.retained(value)
        } else {
            self.apart(value)
        }
    }

    /// Whether deferred code names what a register belongs to.
    fn is_known_to_deferred(&self, reg: Reg) -> bool {
        let facts = &self.state.facts;
        self.locals
            .iter()
            .any(|(&local, &own)| own == reg && facts.is_deferred(local))
            || self.var_of(reg).is_some_and(|var| facts.is_deferred(var))
    }
}
