//! Calls of the library.
//!
//! What a native takes and gives follows from the signature of its entry, and
//! from nothing else: two calls with other type arguments name one native. The
//! call says beside it which types they are. The seven forms of a parameter are:
//!
//! | Form | In the signature | In the call |
//! |---|---|---|
//! | 1 | `x: T` | a value; a function that stands last is the block |
//! | 2 | `t: type<T>` | nothing: a type argument says it |
//! | 3 | `j: job, ...job` | the name of the job; a record of its arguments, with the defaults of the job |
//! | 4 | `...context` | a record of the contexts that are given |
//! | 5 | written in Ryo | a call of that function |
//! | 6 | `var x: T` | see [`super::update`] |
//! | 7 | `x: A \| B` | an object, whose header says which it is |
//!
//! Whether the native waits is asked for these type arguments
//! ([`Calls::entry_waits`](ryo_sema::calls::Calls::entry_waits)): what encodes
//! its argument waits only for markup in it. So one image can have a native in
//! both forms.
//!
//! The defaults of the job stand where its arguments do, among those of the
//! entry.
//!
//! # A function in Ryo
//!
//! It is an instance like that of any other function; its type arguments are
//! those of the call, and behind them the types that were chosen (form 7). If the
//! program has no body for it, a function is declared that can wait and that has
//! no body either; that is noted, and the caller is finished all the same.
//!
//! ## Alternatives rejected
//!
//! - **The types of the values as the types of the native**: each call would
//!   declare a native of its own, and none would fit the binding table, which
//!   knows a type argument by its number.

use super::super::expr::work::Fx;
use super::super::{Cx, Value};
use super::function::{arguments, call_func, call_with, default_for, instance};
use super::unit::declare;
use crate::image::ImageBuilder;
use crate::lir::abi::{
    CallTypes, NativeDecl, NativeParam, ParamForm as Form, ResultShape, SlotType, TypeArg, ValueOf,
};
use crate::lir::id::{FuncId, NativeId, Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::FieldInit;
use crate::lir::reg::Use;
use crate::lir::rules::Env;
use crate::lir::ty::{FieldDecl, Repr, Ret, TyRef};
use crate::lir::wire::List;
use ryo_base::Span;
use ryo_sema::calls::Unit;
use ryo_sema::calls::acts::written_in_ryo;
use ryo_sema::effects::can_wait;
use ryo_sema::hir::{
    ArgParam, ArgValue, BodyOwner, Call, Callee, ContextRef, ExprId, ExprKind, GivenJob,
    Implementation, LibraryEntry, Node,
};
use ryo_sema::ty::{EntryRef, Param, ParamDefault, ParamForm, Ty, TyKind};

/// What runs when an entry is called.
#[derive(Debug)]
pub(super) enum Entered {
    /// A function of the image.
    Function {
        func: FuncId,
        is_never: bool,
    },
    Native(Native),
}

/// A native, with the types of one instance.
#[derive(Debug)]
pub(super) struct Native {
    id: NativeId,
    type_args: Vec<Ret>,
    /// What it yields.
    result: Ret,
    /// Whether it waits by itself.
    waits: bool,
    /// Whether it is given a function, which can wait.
    is_given_function: bool,
}

impl Native {
    fn call<'l>(
        &'l self,
        receiver: Option<TypeId>,
        results: List<'l, Reg>,
        args: List<'l, Use>,
        waits: bool,
    ) -> Inst<'l> {
        let native = self.id;
        let types = CallTypes {
            type_args: List::of(&self.type_args),
            result: receiver.or(self.result.value().map(|ty| ty.ty)),
            value: receiver.map(|_| self.result),
        };
        if waits {
            Inst::CallNativeWait {
                results,
                native,
                types,
                args,
            }
        } else {
            Inst::CallNative {
                results,
                native,
                types,
                args,
            }
        }
    }
}

impl Entered {
    /// The call by the function that is added for a value.
    pub(super) fn call<'l>(
        &'l self,
        image: &ImageBuilder,
        results: List<'l, Reg>,
        args: List<'l, Use>,
    ) -> Inst<'l> {
        match self {
            Entered::Function { func, .. } => {
                let func = *func;
                let waits = image.signature(func).is_none_or(|s| s.suspending);
                if waits {
                    Inst::CallWait {
                        results,
                        func,
                        args,
                    }
                } else {
                    Inst::Call {
                        results,
                        func,
                        args,
                    }
                }
            }
            Entered::Native(native) => {
                let waits = native.waits || native.is_given_function;
                native.call(None, results, args, waits)
            }
        }
    }
}

/// What a call names in the library.
#[derive(Clone, Copy)]
struct Named<'p> {
    entry: EntryRef,
    known: &'p LibraryEntry,
    type_args: &'p [Ty],
    job: Option<&'p GivenJob>,
    choices: &'p [(u32, Ty)],
}

fn named<'p>(cx: &mut Cx<'_, '_, 'p>, call: &'p Call) -> Option<Named<'p>> {
    let Callee::Library {
        entry,
        type_args,
        job,
        choices,
    } = &call.callee
    else {
        cx.defect("a call of the library that names no entry");
        return None;
    };
    let Some(known) = cx.whole.calls.program().entry(*entry) else {
        cx.defect("a call of an entry that the library does not have");
        return None;
    };
    Some(Named {
        entry: *entry,
        known,
        type_args,
        job: job.as_ref(),
        choices,
    })
}

/// A call of an entry that changes nothing.
pub(super) async fn library<'p>(f: Fx<'_, '_, '_, '_, 'p>, expr: ExprId, call: &'p Call) -> Value {
    let mark = f.cx().mark();
    let given = arguments(f, call).await;
    let mut cx = f.cx();
    let cx = &mut **cx;
    let (_, value) = called(cx, expr, call, &given?, None)?;
    cx.leave_with(mark, value)
}

/// Calls an entry with the values of its arguments. `receiver` is what the call
/// changes, in a register whose count it takes. Gives back the changed one, and
/// the value of the call.
pub(super) fn called<'p>(
    cx: &mut Cx<'_, '_, 'p>,
    expr: ExprId,
    call: &'p Call,
    given: &[Option<Reg>],
    receiver: Option<Reg>,
) -> Option<(Option<Reg>, Value)> {
    let span = cx.body.expr(expr).span;
    let named = named(cx, call)?;
    let values = all_values(cx, call, &named, given, receiver, span)?;
    let types: Vec<Option<TyRef>> = values
        .iter()
        .map(|value| value.map(|value| cx.type_of_reg(value)))
        .collect();
    let mut target = entered(
        cx,
        named.entry,
        named.type_args,
        named.choices,
        &types,
        span,
    )?;
    let native = match &mut target {
        Entered::Function { .. } if receiver.is_some() => {
            // No function in Ryo has a parameter that it changes.
            cx.defect("a function that changes its argument");
            return None;
        }
        Entered::Function { func, is_never } => {
            let body = written_in_ryo(cx.whole.calls.program(), named.entry)
                .and_then(|def| instance(cx, BodyOwner::Def(def), &instance_args(&named)));
            let value = match body {
                Some(body) => call_with(cx, body, &values, span),
                None => {
                    let args: Vec<Reg> = values.iter().flatten().copied().collect();
                    call_func(cx, *func, &args, *is_never, span)
                }
            };
            return Some((None, value));
        }
        Entered::Native(native) => native,
    };
    responses(cx, call, &named, &mut native.type_args)?;
    let mut args: Vec<Use> = Vec::with_capacity(values.len() + 1);
    args.extend(receiver.map(Use::take));
    args.extend(values.iter().flatten().map(|&value| Use::read(value)));
    let waits = can_wait(cx.whole.calls, cx.id, Node::Expr(expr));
    let changed = receiver.map(|receiver| cx.type_of_reg(receiver));
    let updated = changed.map(|ty| cx.owned(ty));
    let yielded = native.result.value().map(|ty| cx.fresh(ty));
    let results: Vec<Reg> = updated.into_iter().chain(yielded).collect();
    let receiver = changed.map(|ty| ty.ty);
    let (results, args) = (List::of(&results), List::of(&args));
    cx.emit_at(span, native.call(receiver, results, args, waits));
    if native.result == Ret::Never {
        cx.never(span, "a function of the type `never` came back");
        return None;
    }
    let value = yielded.and_then(|value| cx.made(value));
    Some((updated, value))
}

/// The type arguments of the function behind an entry written in Ryo.
fn instance_args(named: &Named<'_>) -> Vec<Ty> {
    let chosen = named.choices.iter().map(|&(_, ty)| ty);
    named.type_args.iter().copied().chain(chosen).collect()
}

/// What becomes a response before the call gets it is one for the native, too
/// (§13.2).
fn responses(
    cx: &mut Cx<'_, '_, '_>,
    call: &Call,
    named: &Named<'_>,
    type_args: &mut [Ret],
) -> Option<()> {
    let types = &cx.whole.calls.program().types;
    for arg in &call.args {
        let (ArgParam::Param(n), &ArgValue::Expr(value)) = (arg.param, &arg.value) else {
            continue;
        };
        let node = cx.body.expr(value);
        if !matches!(node.kind, ExprKind::ResultConversion(_)) {
            continue;
        }
        let Some(param) = named.known.signature.params.get(n as usize) else {
            cx.defect("a parameter that an entry does not have");
            return None;
        };
        if let ParamForm::Value(ty) = param.form
            && let TyKind::Param(param) = types.kind(types.resolve(ty))
            && let Some(place) = type_args.get_mut(param.index as usize)
        {
            *place = cx.ret_of(node.ty);
        }
    }
    Some(())
}

/// A value for each parameter: what is written, then the defaults, then what is
/// made of the arguments of a job and of the contexts. `None` for a parameter
/// that takes none, and for the one that is changed: the native gets `receiver`
/// before all others, and only the defaults read it here.
fn all_values(
    cx: &mut Cx<'_, '_, '_>,
    call: &Call,
    named: &Named<'_>,
    given: &[Option<Reg>],
    receiver: Option<Reg>,
    span: Span,
) -> Option<Vec<Option<Reg>>> {
    let program = cx.whole.calls.program();
    let params = &named.known.signature.params;
    let job = named.job.and_then(|job| {
        let signature = program.def(job.def).kind.signature()?;
        Some((job, signature))
    });
    let mut values = vec![None; params.len()];
    let is_changed = |param: &Param| matches!(param.form, ParamForm::Updated(_));
    let changed = params.iter().position(is_changed);
    if let Some(place) = changed {
        values[place] = receiver;
    }
    let mut of_job = vec![None; job.map_or(0, |(_, signature)| signature.params.len())];
    let mut contexts = Vec::new();
    for (arg, &value) in call.args.iter().zip(given) {
        let place = match arg.param {
            ArgParam::Param(n) => values.get_mut(n as usize),
            ArgParam::JobParam(n) => of_job.get_mut(n as usize),
            ArgParam::Context(context) => {
                contexts.push((context, value?));
                continue;
            }
            ArgParam::Position(_) | ArgParam::Label(_) => None,
        };
        match place {
            Some(place) => *place = value,
            None => {
                cx.defect("an argument without its parameter");
                return None;
            }
        }
    }
    for (n, param) in (0u32..).zip(params) {
        let place = n as usize;
        let is_left_out = call.defaults.contains(&n);
        match &param.form {
            ParamForm::Value(ty) if is_left_out => {
                let owner = default_of(cx, named, n, param.default)?;
                let args = named.type_args;
                let value = default_for(cx, owner, args, Some(*ty), &values, span)?;
                values[place] = Some(value);
            }
            ParamForm::Choice(_) => {
                let chosen = named.choices.iter().find(|&&(param, _)| param == n);
                let ty = chosen.map(|&(_, ty)| ty);
                if is_left_out {
                    let owner = default_of(cx, named, n, param.default)?;
                    let args = named.type_args;
                    values[place] = Some(default_for(cx, owner, args, ty, &values, span)?);
                }
                let is_object = |value: Reg| cx.is_counted(cx.type_of_reg(value));
                if !values[place].is_some_and(is_object) {
                    cx.defect("a choice of what is no object");
                    return None;
                }
            }
            ParamForm::Job => {
                let Some((job, _)) = job else {
                    cx.defect("a call that names no job");
                    return None;
                };
                let name = cx.whole.name_of(job.def);
                let name = cx.whole.str_const(&name);
                values[place] = Some(cx.constant(name, TypeId::STR));
            }
            ParamForm::JobRest => {
                let Some((job, signature)) = job else {
                    cx.defect("a call that names no job");
                    return None;
                };
                for &n in &job.defaults {
                    let param = signature.params.get(n as usize);
                    let Some((param, ParamDefault::Site(site))) = param.map(|p| (p, p.default))
                    else {
                        cx.defect("a default of a parameter that has none");
                        return None;
                    };
                    let owner = BodyOwner::Site(site);
                    let value = default_for(cx, owner, &[], param.ty(), &of_job, span)?;
                    of_job[n as usize] = Some(value);
                }
                let mut fields = Vec::with_capacity(signature.params.len());
                for (param, &value) in signature.params.iter().zip(&of_job) {
                    let ty = param.ty().map(|ty| cx.whole.type_in(ty, &[]));
                    let (Some(ty), Some(value)) = (ty.and_then(Ret::value), value) else {
                        cx.defect("a parameter of a job without a value");
                        return None;
                    };
                    let name = program.types.text(param.name.symbol);
                    fields.push((name.to_owned(), ty, value));
                }
                values[place] = Some(record_of(cx, fields));
            }
            ParamForm::ContextRest => {
                let mut fields = Vec::with_capacity(contexts.len());
                for &(context, value) in &contexts {
                    let name = match context {
                        ContextRef::Request => "req".to_owned(),
                        ContextRef::Def(def) => cx.whole.name_of(def),
                    };
                    let Some((_, ty)) = cx.whole.context(context) else {
                        cx.defect("a context that was not declared");
                        return None;
                    };
                    fields.push((name, ty, value));
                }
                values[place] = Some(record_of(cx, fields));
            }
            ParamForm::Value(_) | ParamForm::Updated(_) | ParamForm::Type(_) => {}
        }
    }
    if let Some(place) = changed {
        values[place] = None;
    }
    Some(values)
}

/// Whose body a default of an entry is.
fn default_of(
    cx: &mut Cx<'_, '_, '_>,
    named: &Named<'_>,
    param: u32,
    default: ParamDefault,
) -> Option<BodyOwner> {
    let entry = named.entry;
    match default {
        ParamDefault::Entry => Some(BodyOwner::EntryDefault { entry, param }),
        ParamDefault::Site(site) => Some(BodyOwner::Site(site)),
        ParamDefault::None => {
            cx.defect("a default of a parameter that has none");
            None
        }
    }
}

/// A new record of these values, each with the name and the type of its field.
fn record_of(cx: &mut Cx<'_, '_, '_>, fields: Vec<(String, TyRef, Reg)>) -> Reg {
    let mut inits = Vec::with_capacity(fields.len());
    let mut decls = Vec::with_capacity(fields.len());
    for (name, ty, value) in fields {
        inits.push(FieldInit::Value(cx.take(value)));
        decls.push(FieldDecl {
            name: name.into(),
            ty,
            optional: false,
        });
    }
    let ty = cx.whole.record_type(decls.into());
    let dst = cx.owned(ty);
    let fields = List::of(&inits);
    cx.emit(Inst::NewObject { dst, ty, fields });
    cx.keep(dst);
    dst
}

/// What runs for an entry with these type arguments and choices. `given` has the
/// types of the values that a call gives it.
pub(super) fn entered(
    cx: &mut Cx<'_, '_, '_>,
    entry: EntryRef,
    type_args: &[Ty],
    choices: &[(u32, Ty)],
    given: &[Option<TyRef>],
    span: Span,
) -> Option<Entered> {
    let program = cx.whole.calls.program();
    let Some(known) = program.entry(entry) else {
        cx.defect("a call of an entry that the library does not have");
        return None;
    };
    let Some(result) = known.signature.result.ty() else {
        cx.defect("an entry without the type of its result");
        return None;
    };
    if let Implementation::Prelude { .. } = known.implementation {
        let args: Vec<Ty> = type_args
            .iter()
            .copied()
            .chain(choices.iter().map(|&(_, ty)| ty))
            .collect();
        let body =
            written_in_ryo(program, entry).and_then(|def| instance(cx, BodyOwner::Def(def), &args));
        if let Some(body) = body
            && let Some(&func) = cx.whole.funcs.get(&Unit::Body(body))
        {
            let is_never = program.body(body).result == Ty::NEVER;
            return Some(Entered::Function { func, is_never });
        }
        let result = cx.whole.type_in(result, type_args);
        let func = stub(cx, entry, known, type_args, given, result, span);
        let is_never = result == Ret::Never;
        return Some(Entered::Function { func, is_never });
    }
    let info = cx.whole.calls.library().get(entry);
    let Some(symbol) = info.and_then(|info| info.symbol.clone()) else {
        cx.lacks("a native without a symbol", span);
        return None;
    };
    let params = &known.signature.params;
    let mut is_given_function = false;
    let mut takes = Vec::with_capacity(params.len());
    for (n, param) in params.iter().enumerate() {
        takes.push(match &param.form {
            ParamForm::Value(ty) => {
                let types = &program.types;
                let is_function = matches!(types.kind(types.resolve(*ty)), TyKind::Function(..));
                let is_block = is_function && n + 1 == params.len();
                is_given_function |= is_function;
                NativeParam {
                    form: if is_block {
                        Form::Block
                    } else {
                        Form::Ordinary
                    },
                    ..NativeParam::ordinary(value_of(cx, *ty, type_args)?)
                }
            }
            ParamForm::Choice(_) => NativeParam::of_form(Form::Choice),
            ParamForm::Updated(_) => NativeParam::RECEIVER,
            ParamForm::Type(_) => NativeParam::of_form(Form::TypeArg),
            ParamForm::Job => NativeParam::of_form(Form::Job),
            ParamForm::JobRest => NativeParam::of_form(Form::JobArgs),
            ParamForm::ContextRest => NativeParam::of_form(Form::Contexts),
        });
    }
    let updates = matches!(params.first().map(|p| &p.form), Some(ParamForm::Updated(_)));
    let yields = cx.whole.type_in(result, type_args);
    let types = &program.types;
    let shape = match (types.kind(types.resolve(result)), updates) {
        (TyKind::Void, false) => ResultShape::Void,
        (TyKind::Void, true) => ResultShape::Receiver,
        (TyKind::Never, false) => ResultShape::Never,
        (_, true) => ResultShape::ReceiverAnd(value_of(cx, result, type_args)?),
        (_, false) => match value_of(cx, result, type_args)? {
            ValueOf::Slot(slot) => ResultShape::Value(slot),
            ValueOf::Arg(arg) => ResultShape::Arg(arg),
        },
    };
    let waits = cx.whole.calls.entry_waits(entry, type_args);
    let id = cx.whole.native(NativeDecl {
        symbol,
        params: takes.into(),
        result: shape,
        waits,
    });
    Some(Entered::Native(Native {
        id,
        type_args: type_args.iter().map(|&ty| cx.ret_of(ty)).collect(),
        result: yields,
        waits,
        is_given_function,
    }))
}

/// A type as the signature of a native has it.
fn value_of(cx: &mut Cx<'_, '_, '_>, ty: Ty, type_args: &[Ty]) -> Option<ValueOf> {
    let types = &cx.whole.calls.program().types;
    let is_param = |ty: Ty| match types.kind(types.base(ty)) {
        TyKind::Param(param) => u8::try_from(param.index).ok(),
        _ => None,
    };
    if let Some(index) = is_param(ty) {
        return Some(ValueOf::Arg(TypeArg::new(index)));
    }
    if types.is_nullable(ty)
        && let Some(index) = is_param(types.without_null(ty))
    {
        return Some(ValueOf::Arg(TypeArg::nullable(index)));
    }
    let Some(held) = cx.whole.type_in(ty, type_args).value() else {
        cx.defect("a native that takes or gives what has no value");
        return None;
    };
    // What is made of a type parameter differs from call to call. If it is no
    // object, a call has other words than another.
    let is_open = types.has_param(ty) && cx.whole.image.types().repr(held.ty) == Some(Repr::Ref);
    Some(if is_open {
        ValueOf::Slot(SlotType::Open {
            nullable: held.nullable,
        })
    } else {
        ValueOf::fixed(held)
    })
}

/// The function that stands for one written in Ryo which the program lacks.
fn stub(
    cx: &mut Cx<'_, '_, '_>,
    entry: EntryRef,
    known: &LibraryEntry,
    type_args: &[Ty],
    given: &[Option<TyRef>],
    result: Ret,
    span: Span,
) -> FuncId {
    let mut params = Vec::with_capacity(known.signature.params.len());
    for (n, param) in known.signature.params.iter().enumerate() {
        params.extend(match param.form {
            ParamForm::Value(ty) => cx.whole.type_in(ty, type_args).value(),
            _ => given.get(n).copied().flatten(),
        });
    }
    let key = (entry, params.into_boxed_slice(), result);
    if let Some(&func) = cx.whole.made.stubs.get(&key) {
        return func;
    }
    let func = declare(cx.whole, &key.1, result, true);
    cx.whole.made.stubs.insert(key, func);
    cx.missing("a function of the library in Ryo", span);
    func
}
