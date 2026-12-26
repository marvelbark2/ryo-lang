//! Which calls do nothing whose value nobody uses (§7.2(4)).

use super::lab::{Lab, set};
use super::tree::{Pen, Piece, World, numbered};
use crate::calls::{Gaps, Order, Unit};
use crate::effects;
use crate::hir::{
    ArgParam, Arm, BodyBuilder, BodyKind, BodyOwner, Call, CallForm, Callee, Conversion, DefKind,
    ExprId, ExprKind, FunctionDecl, Handler, HeaderRef, ItRole, LocalOrigin, OnDecl, PatKind,
    SiteKind, StmtKind, Subject, Target,
};
use crate::ty::{DefId, ParamDefault, Ty, TypeParamDecl};
use ryo_base::Span;
use ryo_sig::Effect;

/// Functions that each drop a value, and whether that is refused.
pub(super) struct Cases {
    pub(super) w: World,
    all: Vec<(DefId, Vec<Span>)>,
}

impl Cases {
    pub(super) fn new() -> Cases {
        let w = World::new();
        let all = Vec::new();
        Cases { w, all }
    }

    /// A function that evaluates this and drops the value. The call is refused if
    /// `is_idle`.
    pub(super) fn case(&mut self, is_idle: bool, draw: impl FnOnce(&mut Pen<'_>) -> ExprId) {
        self.inside(&[], |d, _| {
            let call = draw(d);
            let found = is_idle.then(|| d.span_of(call));
            (call, found.into_iter().collect())
        });
    }

    /// The same for a value in which the calls stand that are refused.
    pub(super) fn inside(
        &mut self,
        params: &[Ty],
        draw: impl FnOnce(&mut Pen<'_>, &[crate::hir::LocalId]) -> (ExprId, Vec<Span>),
    ) {
        let name = format!("case{}", self.all.len());
        let def = self.w.declare(&name, params, Ty::VOID);
        let mut expected = Vec::new();
        self.w.draw(def, |d, params| {
            let (value, found) = draw(d, params);
            expected = found;
            d.dropped(value)
        });
        self.all.push((def, expected));
    }

    fn check(self) -> Lab {
        self.check_with(|_| {})
    }

    fn check_with(self, change: impl FnOnce(&mut Lab)) -> Lab {
        let mut lab = Lab::new(self.w);
        change(&mut lab);
        Cases::compare(&lab, &self.all);
        lab
    }

    /// The same for a program that may lack a body.
    pub(super) fn check_unchecked(self) {
        Cases::compare(&Lab::unchecked(self.w), &self.all);
    }

    /// Each by itself, and with what is kept of those before it or after it.
    fn compare(lab: &Lab, all: &[(DefId, Vec<Span>)]) {
        let calls = lab.calls();
        let gaps = Gaps::of(&calls, &Order::of(&calls));
        let mut forth = effects::IdleCalls::new(&calls, &gaps);
        let mut back = forth.clone();
        let ask = |kept: &mut effects::IdleCalls<'_, '_>, def: DefId| -> Vec<Span> {
            let reports = kept.check(lab.body(def));
            reports.iter().map(ryo_base::Diagnostic::span).collect()
        };
        for (n, (def, expected)) in all.iter().enumerate() {
            assert_eq!(lab.idle(*def), *expected, "case {n}");
            assert_eq!(ask(&mut forth, *def), *expected, "case {n} after others");
        }
        for (n, (def, expected)) in all.iter().enumerate().rev() {
            assert_eq!(ask(&mut back, *def), *expected, "case {n} before others");
        }
    }
}

/// A function that yields an `int`, after this.
pub(super) fn finds(
    w: &mut World,
    name: &str,
    first: impl FnOnce(&mut Pen<'_>) -> Vec<ExprId>,
) -> DefId {
    let def = w.declare(name, &[], Ty::INT);
    w.draw(def, |d, _| {
        let first = first(d);
        let one = d.int();
        d.with_value(first, Some(one))
    });
    def
}

/// To take the last item of a list and drop it is refused, and to add one,
/// which yields nothing, is not.
#[test]
fn a_dropped_value_is_refused_if_nothing_else_happens() {
    let mut cases = Cases::new();
    let pop = cases.w.finder();
    let push = cases.w.entry("coll", "push", &[], Ty::VOID);
    cases.case(true, |d| d.call_entry(pop, Vec::new(), Ty::INT));
    cases.case(false, |d| d.call_entry(push, Vec::new(), Ty::VOID));
    // What is no call is another rule's.
    cases.case(false, |d| d.int());
    let lab = cases.check();
    let calls = lab.calls();
    let gaps = Gaps::of(&calls, &Order::of(&calls));
    let bodies = lab.program.bodies().ids();
    let reports: Vec<_> = bodies
        .flat_map(|body| effects::check_idle_calls(&calls, &gaps, body))
        .collect();
    assert_eq!(
        super::lab::said(&reports),
        ["EFF0006 this call does nothing but find a value, which is not used"]
    );
}

/// An effect saves a call, wherever it comes from and whenever it happens.
#[test]
fn an_effect_saves_a_call() {
    let mut cases = Cases::new();
    let w = &mut cases.w;
    let quiet = finds(w, "quiet", |_| Vec::new());
    let waits = finds(w, "waits", |d| vec![d.waits()]);
    let looks = finds(w, "looks", |d| vec![d.does(Effect::Time)]);
    let [commits, answers] = ["after_commit", "after_response"].map(|entry| {
        finds(w, entry, |d| {
            let block = d.thunk(|d| d.does(Effect::Emit));
            vec![d.give("held", entry, block)]
        })
    });
    let thunk = w.thunk();
    let run = w.entry("doers", "run_for", &[thunk], Ty::INT);
    let asks = w.client(None, &[(crate::hir::Verb::Get, None)])[0];
    cases.case(true, |d| d.call_def(quiet, Vec::new()));
    cases.case(true, |d| d.call_def(waits, Vec::new()));
    for def in [looks, commits, answers] {
        cases.case(false, |d| d.call_def(def, Vec::new()));
    }
    cases.case(true, |d| {
        let block = d.thunk(|d| d.nothing());
        d.call_entry(run, vec![block], Ty::INT)
    });
    cases.case(false, |d| {
        let block = d.thunk(|d| d.does(Effect::Env));
        d.call_entry(run, vec![block], Ty::INT)
    });
    cases.case(false, |d| {
        let name = d.named(asks);
        d.call_entry(run, vec![name], Ty::INT)
    });
    cases.check();
}

/// An error that comes out of the call saves it, and one that stays inside does
/// not.
#[test]
fn an_error_saves_a_call() {
    let mut cases = Cases::new();
    let w = &mut cases.w;
    let error = w.error("Full", Ty::INT);
    let throws = finds(w, "throws", |_| Vec::new());
    let thunk = w.thunk();
    let fails = w.entry("doers", "fail", &[], Ty::INT);
    w.change(fails, |info| {
        info.errors = crate::hir::ErrorSet::of([error], false);
    });
    let run = w.entry("doers", "run_for", &[thunk], Ty::INT);
    let each = w.entry("sockets", "each", &[thunk], Ty::INT);
    cases.case(false, |d| d.call_def(throws, Vec::new()));
    cases.case(false, |d| d.call_entry(fails, Vec::new(), Ty::INT));
    for (entry, is_idle) in [(run, false), (each, true)] {
        cases.case(is_idle, |d| {
            let block = d.thunk(|d| d.nothing());
            d.call_entry(entry, vec![block], Ty::INT)
        });
    }
    let blocks = [cases.all[2].0, cases.all[3].0];
    let lab = cases.check_with(|lab| {
        for def in blocks {
            let lambda = lab.lambda(def);
            lab.throws(lambda, error);
        }
        let body = lab.body(throws);
        lab.throws(Unit::Body(body), error);
    });
    drop(lab);
}

/// To read text may fail; to convert a number does not.
#[test]
fn to_read_text_may_fail() {
    let mut cases = Cases::new();
    cases.case(false, |d| {
        let args = numbered(vec![d.text()], ArgParam::Param);
        d.call(Ty::INT, Callee::Parse(Ty::INT), args)
    });
    cases.case(true, |d| {
        let args = numbered(vec![d.int()], ArgParam::Param);
        d.call(Ty::DECIMAL, Callee::Convert, args)
    });
    cases.check();
}

/// A query that nobody runs is not sent: that its table is read, or that the
/// policy of the table reads a context, is no reason to build it.
#[test]
fn a_query_that_is_only_built_is_refused() {
    let mut cases = Cases::new();
    let w = &mut cases.w;
    let table = w.define("Note");
    let [policy, _] = w.table(table, [true, false]);
    let row = w.p.types_mut().declared(table, &[]);
    let owner = BodyOwner::Site(policy.expect("it has one"));
    w.body(owner, BodyKind::Policy, Ty::BOOL, |d| {
        d.param("it", row, LocalOrigin::It(ItRole::PolicyRow));
        let (time, yes) = (d.does(Effect::Time), d.yes());
        d.with_value(vec![time], Some(yes))
    });
    let query = w.p.types_mut().query(row);
    let build = |d: &mut Pen<'_>| {
        let cond = d.lambda_of(&[row], |d, _| d.yes());
        d.of_table(table, "where", vec![cond], query)
    };
    cases.case(true, build);
    cases.case(false, |d| d.count(table, "count"));
    cases.check();
}

/// What a value or a parameter does when it is called is not known, unless all
/// that it can be is.
#[test]
fn a_call_of_a_value_is_refused_if_nothing_can_happen() {
    for effect in [None, Some(Effect::Time)] {
        let mut cases = Cases::new();
        let ty = cases.w.p.types_mut().function(&[], Ty::INT);
        let one = finds(&mut cases.w, "one", |_| Vec::new());
        cases.w.plain("names", |d| {
            let name = d.named(one);
            d.all(vec![name])
        });
        cases.w.plain("others", |d| {
            let other = d.lambda_of(&[], |d, _| {
                let first = effect.map(|effect| d.does(effect));
                let one = d.int();
                d.with_value(first.into_iter().collect(), Some(one))
            });
            d.all(vec![other])
        });
        // Out of a list nobody knows which function it is.
        let all = cases.w.p.types_mut().list(ty);
        cases.inside(&[all], |d, params| {
            let list = d.local(params[0]);
            let at = crate::hir::At::One(d.int());
            let kind = ExprKind::Index { subject: list, at };
            let value = d.expr(ty, kind);
            let call = d.call_value(value, Vec::new());
            let found = effect.is_none().then(|| d.span_of(call));
            (call, found.into_iter().collect())
        });
        cases.inside(&[ty], |d, params| {
            let value = d.local(params[0]);
            (d.call_value(value, Vec::new()), Vec::new())
        });
        cases.check();
    }
}

/// The one function of a type throws. That saves a call of a value of the type,
/// and no call that only keeps one, whichever is looked at first.
#[test]
fn what_a_value_throws_saves_only_a_call_of_it() {
    for kept_first in [false, true] {
        let mut w = World::new();
        let error = w.error("Full", Ty::INT);
        let one = w.p.types_mut().function(&[], Ty::INT);
        let maybe = w.p.types_mut().nullable(one);
        let keep = w.entry("doers", "keep_one", &[maybe], Ty::INT);
        let thrower = w.plain("thrower", |d| {
            let throws = d.thunk(|d| d.int());
            d.all(vec![throws])
        });
        let all = w.p.types_mut().list(one);
        let user = w.declare("user", &[all], Ty::VOID);
        let mut kept = None;
        w.draw(user, |d, params| {
            let mut calls = [false, true].map(|is_kept| {
                let list = d.local(params[0]);
                let value = d.item(list);
                if !is_kept {
                    return d.call_value(value, Vec::new());
                }
                let value = d.nullable(value);
                let call = d.call_entry(keep, vec![value], Ty::INT);
                kept = Some(d.span_of(call));
                call
            });
            if kept_first {
                calls.reverse();
            }
            let [first, last] = calls.map(|call| d.dropped(call));
            d.block(vec![Piece::Void(first)], Some(last))
        });
        let mut lab = Lab::new(w);
        let lambda = lab.lambda(thrower);
        lab.throws(lambda, error);
        assert_eq!(lab.idle(user), Vec::from_iter(kept));
    }
}

/// A function under a name of its own is as good as one that is written where
/// it is given, and one that is put into a record does nothing there.
#[test]
fn a_function_under_a_name_saves_a_call_if_it_does_something() {
    let mut cases = Cases::new();
    let thunk = cases.w.thunk();
    let run = cases.w.entry("doers", "run_for", &[thunk], Ty::INT);
    for effect in [None, Some(Effect::Time)] {
        cases.inside(&[], |d, _| {
            let block = d.thunk(|d| match effect {
                Some(effect) => d.does(effect),
                None => d.nothing(),
            });
            let (stmt, local) = d.bind(block);
            let value = d.local(local);
            let call = d.call_entry(run, vec![value], Ty::INT);
            let found = effect.is_none().then(|| d.span_of(call));
            let all = d.dropped_after(vec![Piece::Stmt(stmt)], call);
            (all, found.into_iter().collect())
        });
    }
    // Whoever calls the function gives the parameter.
    cases.inside(&[thunk], |d, params| {
        let value = d.local(params[0]);
        (d.call_entry(run, vec![value], Ty::INT), Vec::new())
    });
    let (def, ty) = cases.w.declare_record("Holder");
    let site = cases.w.fill_record(def, &[thunk]);
    cases.w.draw_default(site, |d| d.yes());
    cases.inside(&[thunk], |d, params| {
        let args = numbered(vec![d.local(params[0])], ArgParam::Param);
        let call = Call {
            callee: Callee::Record(ty),
            args,
            defaults: vec![1],
            form: CallForm::Plain,
            name: d.w.span(),
        };
        let call = d.expr(ty, ExprKind::Call(call));
        (call, vec![d.span_of(call)])
    });
    cases.check();
}

/// To read a value from outside runs the defaults of all that is in it, and an
/// empty form has them too. Nothing else about reading saves the call.
#[test]
fn what_reads_a_value_is_saved_by_the_defaults_in_it() {
    let effects = [None, Some(Effect::DbRead)];
    let mut cases = Cases::new();
    let w = &mut cases.w;
    let mut types = Vec::new();
    for effect in effects {
        let (def, inner) = w.declare_record("Inner");
        let site = w.fill_record(def, &[]);
        w.draw_default(site, |d| {
            let first = effect.map(|effect| d.does(effect));
            let yes = d.yes();
            d.with_value(first.into_iter().collect(), Some(yes))
        });
        // Two outer ones hold the inner one and themselves, and do nothing.
        let outer = ["Left", "Right"].map(|name| {
            let (def, outer) = w.declare_record(name);
            let own = w.p.types_mut().list(outer);
            let site = w.fill_record(def, &[inner, own]);
            w.draw_default(site, |d| d.yes());
            outer
        });
        // Whoever reads this one finds the inner one twice.
        let (def, both) = w.declare_record("Both");
        let site = w.fill_record(def, &outer);
        w.draw_default(site, |d| d.yes());
        types.push((effect.is_none(), [inner, outer[0], outer[1], both]));
    }
    let entries = [("json", "decode"), ("forms", "Form.empty")]
        .map(|(part, name)| w.maker_of_any(part, name));
    for (is_idle, types) in types {
        for ty in types {
            for entry in entries {
                cases.case(is_idle, |d| d.make_with(entry, ty));
            }
        }
    }
    cases.check();
}

/// Each instance of a generic function has a body of its own, and a default has
/// one for all or one for each.
#[test]
fn instances_are_looked_at_one_by_one() {
    let mut cases = Cases::new();
    let w = &mut cases.w;
    let generic = w.define("generic");
    let name = w.name("T");
    let mut signature = w.signature(&[Ty::BOOL], Ty::INT);
    signature
        .type_params
        .push(TypeParamDecl { name, bound: None });
    let mut left_out = Vec::new();
    for def in [generic, w.define("for_all"), w.define("for_each")] {
        let mut signature = signature.clone();
        let span = w.span();
        let site = w.p.site(def, SiteKind::ParamDefault(0), span);
        signature.params[0].default = ParamDefault::Site(site);
        let component = false;
        let decl = FunctionDecl {
            signature,
            component,
        };
        w.p.set_kind(def, DefKind::Function(decl));
        left_out.push((def, site));
    }
    let of_type = |w: &mut World, owner, kind, ty: Option<Ty>, effect: Option<Effect>| {
        let span = w.span();
        let b = BodyBuilder::new(owner, kind, span).with_type_args(Vec::from_iter(ty));
        let mut d = Pen { w, b };
        let result = match kind {
            BodyKind::Default => Ty::BOOL,
            _ => {
                d.param("p", Ty::BOOL, LocalOrigin::Param(0));
                Ty::INT
            }
        };
        let act = effect.map(|effect| d.does(effect));
        let value = if result == Ty::INT { d.int() } else { d.yes() };
        let root = d.with_value(act.into_iter().collect(), Some(value));
        d.finish(root, result);
    };
    let types = [(Ty::INT, None), (Ty::STR, Some(Effect::Time))];
    for (n, &(def, site)) in left_out.iter().enumerate() {
        for (ty, effect) in types {
            let own = effect.filter(|_| n == 0);
            of_type(w, BodyOwner::Def(def), BodyKind::Function, Some(ty), own);
            if n == 2 {
                of_type(
                    w,
                    BodyOwner::Site(site),
                    BodyKind::Default,
                    Some(ty),
                    effect,
                );
            }
        }
        if n < 2 {
            of_type(w, BodyOwner::Site(site), BodyKind::Default, None, None);
        }
    }
    for (n, &(def, _)) in left_out.iter().enumerate() {
        for (ty, effect) in types {
            let is_idle = n == 1 || effect.is_none();
            cases.case(is_idle, |d| {
                let type_args = vec![ty];
                let call = Call {
                    callee: Callee::Function { def, type_args },
                    args: Vec::new(),
                    defaults: vec![0],
                    form: CallForm::Plain,
                    name: d.w.span(),
                };
                d.expr(Ty::INT, ExprKind::Call(call))
            });
        }
    }
    cases.check();
}

/// Markup that is made and dropped is another rule's, whatever is in it.
#[test]
fn markup_is_no_call() {
    let mut cases = Cases::new();
    cases.case(false, |d| {
        d.operation(Subject::Markup, "Deferred", Vec::new(), Ty::HTML)
    });
    cases.check_unchecked();
}

/// Whatever is left out runs its default, which may do something.
#[test]
fn a_default_saves_a_call() {
    for effect in [None, Some(Effect::Time)] {
        let mut cases = Cases::new();
        let ty = cases.w.record("Note", false, |d| {
            let first = effect.map(|effect| d.does(effect));
            let yes = d.yes();
            d.with_value(first.into_iter().collect(), Some(yes))
        });
        cases.case(effect.is_none(), |d| {
            let call = Call {
                callee: Callee::Record(ty),
                args: Vec::new(),
                defaults: vec![0],
                form: CallForm::Plain,
                name: d.w.span(),
            };
            d.expr(ty, ExprKind::Call(call))
        });
        cases.check();
    }
}

/// The value of a block, an `if`, a `match` or a `catch` that nobody uses comes
/// from the last expressions in it.
#[test]
fn the_ends_of_a_branching_are_looked_at() {
    let mut cases = Cases::new();
    let find = cases.w.finder();
    let ints = cases.w.p.types_mut().list(Ty::INT);
    let calls = |d: &mut Pen<'_>| {
        let call = d.call_entry(find, Vec::new(), Ty::INT);
        (call, d.span_of(call))
    };
    cases.inside(&[], |d, _| {
        let (call, at) = calls(d);
        let kind = ExprKind::Block(crate::hir::Block {
            stmts: Vec::new(),
            value: Some(call),
        });
        (d.expr(Ty::VOID, kind), vec![at])
    });
    cases.inside(&[], |d, _| {
        let cond = d.yes();
        let ((then, first), (otherwise, second)) = (calls(d), calls(d));
        let otherwise = Some(otherwise);
        let kind = ExprKind::If {
            cond,
            then,
            otherwise,
        };
        (d.expr(Ty::VOID, kind), vec![first, second])
    });
    cases.inside(&[], |d, _| {
        let subject = d.int();
        let mut found = Vec::new();
        let arms = [0, 1].map(|_| {
            let span = d.w.span();
            let pat = d.b.pat(Ty::INT, span, PatKind::Wildcard);
            let (body, at) = calls(d);
            found.push(at);
            let guard = None;
            Arm {
                pat,
                guard,
                body,
                span,
            }
        });
        let arms = arms.into();
        (d.expr(Ty::VOID, ExprKind::Match { subject, arms }), found)
    });
    cases.inside(&[], |d, _| {
        let ((operand, first), (body, second)) = (calls(d), calls(d));
        let handler = Handler::All { error: None, body };
        let kind = ExprKind::Catch { operand, handler };
        (d.expr(Ty::VOID, kind), vec![first, second])
    });
    // What a loop does again and again.
    cases.inside(&[ints], |d, params| {
        let name = d.w.name("x");
        let local = d.b.local(name.symbol, Ty::INT, name.span, LocalOrigin::For);
        let over = crate::hir::Over::List(d.local(params[0]));
        let (body, at) = calls(d);
        let (names, yields) = (vec![local], false);
        let kind = ExprKind::For {
            over,
            names,
            body,
            yields,
        };
        (d.expr(Ty::VOID, kind), vec![at])
    });
    // A value that is used is nobody's concern, here an argument and a name.
    let take = cases.w.entry("doers", "take", &[Ty::INT], Ty::INT);
    cases.inside(&[], |d, _| {
        let (inner, _) = calls(d);
        let outer = d.call_entry(take, vec![inner], Ty::INT);
        let at = d.span_of(outer);
        (outer, vec![at])
    });
    cases.check();
}

/// The step after `?.` is the call that is dropped.
#[test]
fn a_call_after_a_question_mark_is_looked_at() {
    let mut cases = Cases::new();
    let maybe = cases.w.p.types_mut().nullable(Ty::INT);
    let take = cases.w.entry("doers", "take", &[Ty::INT], Ty::INT);
    cases.inside(&[maybe], |d, params| {
        let subject = d.local(params[0]);
        let mut at = Vec::new();
        let safe = d.safe(subject, |d, value| {
            let call = d.call_entry(take, vec![value], Ty::INT);
            at.push(d.span_of(call));
            call
        });
        (safe, at)
    });
    cases.check();
}

/// A lambda that yields nothing drops what its body yields. What stands for a
/// handler that is only named was not written as a call.
#[test]
fn a_value_that_is_discarded_is_looked_at() {
    let mut cases = Cases::new();
    let find = cases.w.finder();
    cases.inside(&[], |d, _| {
        let call = d.call_entry(find, Vec::new(), Ty::INT);
        let at = d.span_of(call);
        let body = d.convert(call, Conversion::Discard, Ty::VOID);
        let block = d.lambda_yielding(&[], Vec::new(), body, Ty::VOID);
        (d.give("doers", "run", block), vec![at])
    });
    cases.check();
    let mut w = World::new();
    let event = w.record("Made", false, |d| d.yes());
    let found = w.declare("found", &[event], Ty::INT);
    w.draw(found, |d, _| d.int());
    let def = w.define_unnamed();
    let of = |w: &mut World, target| HeaderRef {
        name: w.p.program().def(target).name.expect("it has a name"),
        target: Target::Def(target),
    };
    let crate::ty::TyKind::Declared(made, _) = w.p.types().kind(event) else {
        panic!("it is a record");
    };
    let decl = OnDecl {
        event: of(&mut w, made),
        param: None,
        options: Vec::new(),
        handler: Some(of(&mut w, found)),
    };
    w.p.set_kind(def, DefKind::On(decl));
    w.body(BodyOwner::Def(def), BodyKind::Handler, Ty::VOID, |d| {
        let param = d.param("e", event, LocalOrigin::Param(0));
        let value = d.local(param);
        let call = d.call_def(found, vec![value]);
        d.convert(call, Conversion::Discard, Ty::VOID)
    });
    let lab = Lab::new(w);
    assert_eq!(lab.idle(def), []);
}

/// The values that statements drop: their own, what a `while` repeats, and what is
/// left to a `defer`.
#[test]
fn statements_drop_values() {
    let mut w = World::new();
    let find = w.finder();
    let mut expected = Vec::new();
    let user = w.plain("user", |d| {
        let calls = [0, 1, 2].map(|_| d.call_entry(find, Vec::new(), Ty::INT));
        expected.extend(calls.map(|call| d.span_of(call)));
        let dropped = d.stmt(StmtKind::Expr(calls[2]));
        let deferred = d.stmt(StmtKind::Defer(calls[0]));
        let cond = d.yes();
        let body = calls[1];
        let repeated = d.stmt(StmtKind::While { cond, body });
        let stmts = [dropped, deferred, repeated].map(Piece::Stmt);
        d.block(stmts.into(), None)
    });
    let lab = Lab::new(w);
    assert_eq!(lab.idle(user), expected);
}

/// Something that never yields, or that is wrong already, drops no value; a
/// member that is only read is no call; an entry for tests has its reasons.
#[test]
fn other_reasons_to_say_nothing() {
    let mut cases = Cases::new();
    let w = &mut cases.w;
    let (find, stops) = (w.finder(), w.entry("doers", "stop", &[], Ty::NEVER));
    let expects = w.entry("doers", "expect", &[], Ty::INT);
    w.change(expects, |info| info.is_test = true);
    let take = w.entry("doers", "take", &[Ty::INT], Ty::INT);
    let table = w.define("Note");
    w.table(table, [false, false]);
    cases.case(false, |d| d.call_entry(stops, Vec::new(), Ty::NEVER));
    cases.case(false, |d| d.call_entry(expects, Vec::new(), Ty::INT));
    cases.case(false, |d| {
        let call = Call {
            callee: Callee::Library {
                entry: find,
                type_args: Vec::new(),
                job: None,
                choices: Vec::new(),
            },
            args: Vec::new(),
            defaults: Vec::new(),
            form: CallForm::Bare,
            name: d.w.span(),
        };
        d.expr(Ty::INT, ExprKind::Call(call))
    });
    cases.case(false, |d| d.of_table(table, "where", Vec::new(), Ty::ERROR));
    cases.case(false, |d| {
        let error = d.expr(Ty::ERROR, ExprKind::Error(Vec::new()));
        d.call_entry(take, vec![error], Ty::INT)
    });
    cases.check();
}

/// Where something is not known, the rule says nothing: a slot that is not
/// computed, an entry that nobody lists, an error in what is called.
#[test]
fn what_is_not_known_is_no_reason() {
    let mut cases = Cases::new();
    let w = &mut cases.w;
    let quiet = finds(w, "quiet", |_| Vec::new());
    let wrong = finds(w, "wrong", |d| {
        vec![d.expr(Ty::ERROR, ExprKind::Error(Vec::new()))]
    });
    let above = finds(w, "above", |d| vec![d.call_def(wrong, Vec::new())]);
    for (def, is_idle) in [(quiet, true), (wrong, false), (above, false)] {
        cases.case(is_idle, |d| d.call_def(def, Vec::new()));
    }
    // What is called may itself be what is wrong.
    cases.case(false, |d| {
        let gone = d.expr(Ty::ERROR, ExprKind::Error(Vec::new()));
        d.call(Ty::INT, Callee::Value(gone), Vec::new())
    });
    let user = cases.all[0].0;
    let mut lab = cases.check();
    let body = lab.body(quiet);
    assert_eq!(lab.idle(user).len(), 1);
    let slots = lab.program.body(body).slots.clone();
    for change in [
        |slots: &mut crate::hir::Slots| slots.effects = None,
        |slots: &mut crate::hir::Slots| slots.after_commit = None,
        |slots: &mut crate::hir::Slots| slots.after_response = None,
        |slots: &mut crate::hir::Slots| slots.errors = None,
    ] {
        change(&mut lab.program.body_mut(body).slots);
        assert_eq!(lab.idle(user), []);
        lab.program.body_mut(body).slots = slots.clone();
    }
    let mut w = World::new();
    let entry = w.entry("doers", "unlisted", &[], Ty::INT);
    let user = w.plain("user", |d| {
        let call = d.call_entry(entry, Vec::new(), Ty::INT);
        d.dropped(call)
    });
    w.library = crate::calls::library::Library::default();
    let lab = Lab::new(w);
    assert_eq!(lab.idle(user), []);
    assert!(set(&[]).is_empty());
}
