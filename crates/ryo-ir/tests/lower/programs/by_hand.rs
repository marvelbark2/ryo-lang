//! What a `catch` with arms needs of its error, without all else that belongs to
//! a `catch`: [`flow::arms`] is there for whoever handles failures.
//!
//! A function `arms(e: Error)` whose body is a `catch` with arms is dropped. The
//! code that takes its place tries the arms against `e` itself.

use ryo_ir::image::ConstValue;
use ryo_ir::image::Constant;
use ryo_ir::lir::builder::FuncBuilder;
use ryo_ir::lir::func::FuncKind;
use ryo_ir::lir::func::Pos;
use ryo_ir::lir::id::{SourceId, TypeId};
use ryo_ir::lir::inst::Inst;
use ryo_ir::lir::rules::Env;
use ryo_ir::lir::ty::TyRef;
use ryo_ir::lir::wire::List;
use ryo_ir::lower::expr::State;
use ryo_ir::lower::fail::Defers;
use ryo_ir::lower::{Cx, Lowering, flow};
use ryo_sema::calls::Unit;
use ryo_sema::hir::{Arm, Body, BodyId, BodyOwner, ExprKind, Handler};
use std::collections::HashMap;

/// The arms of the `catch` that a body consists of.
fn arms_of(body: &Body) -> Option<&[Arm]> {
    let mut at = body.root;
    while let ExprKind::Block(block) = &body.exprs()[at].kind {
        at = block.value?;
    }
    match &body.exprs()[at].kind {
        ExprKind::Catch {
            handler: Handler::Arms(arms),
            ..
        } => Some(arms),
        _ => None,
    }
}

pub fn arms(whole: &mut Lowering<'_, '_>) {
    let program = whole.calls.program();
    let ids: Vec<BodyId> = program.bodies().ids().collect();
    for id in ids {
        let body = program.body(id);
        let is_ours = match body.owner {
            BodyOwner::Def(def) => program.types.path(def) == "app.arms",
            _ => false,
        };
        if let (true, Some(arms)) = (is_ours, arms_of(body)) {
            function(whole, id, arms);
        }
    }
}

fn function<'p>(whole: &mut Lowering<'_, 'p>, id: BodyId, arms: &'p [Arm]) {
    let body = whole.calls.program().body(id);
    let func = whole.funcs[&Unit::Body(id)];
    if whole.image.function(func).is_some() {
        return;
    }
    let signature = whole.image.signature(func).expect("a signature").clone();
    let (param, result) = (signature.params[0].ty, signature.results[0]);
    let pos = Pos::new(SourceId(1), 0, 0);
    let code = FuncBuilder::new(&*whole.image, "arms", FuncKind::Function, pos, signature);
    let mut cx = Cx {
        whole,
        id,
        body,
        lambda: None,
        func: code,
        locals: HashMap::new(),
        handler: None,
        defers: Defers::default(),
        state: State::of(body),
    };
    let error = cx.func.param(0);
    cx.known_as_param(error, param);
    let (into, none) = (cx.fresh(result), cx.func.block());
    flow::arms(&mut cx, error, arms, Some(into), none);
    cx.emit(Inst::Return {
        values: List::of(&[into]),
    });
    cx.func.start(none);
    let text = ConstValue::Str("none of them".into());
    let text = cx
        .whole
        .image
        .add_constant(Constant::new(TyRef::of(TypeId::STR), text));
    let text = cx.constant(text, TypeId::STR);
    let own = cx.owned(TypeId::STR);
    cx.emit(Inst::Retain {
        dst: own,
        src: text,
    });
    cx.emit(Inst::Return {
        values: List::of(&[own]),
    });
    let Cx { func: code, .. } = cx;
    let code = code.finish(&*whole.image).expect("a function");
    whole.image.define(func, code);
}
