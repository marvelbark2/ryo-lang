//! Programs in which something was refused already. Nothing may be reported
//! that follows from what is missing there.

use super::idle_calls::{Cases, finds};
use super::lab::{Lab, said};
use super::lost::taken_out;
use super::tree::{Pen, Piece, World, numbered};
use crate::hir::{
    Arg, ArgParam, ArgValue, BodyKind, BodyOwner, Call, CallForm, Callee, ExprId, ExprKind,
    GivenJob, LocalOrigin, Place, PlaceRoot, SiteKind, StmtKind,
};
use crate::ty::{DefId, ParamDefault, SiteId, Ty};
use ryo_sig::Effect;

/// A call with these arguments that leaves some out.
fn leaves_out(d: &mut Pen<'_>, callee: Callee, args: Vec<ExprId>, defaults: Vec<u32>) -> ExprId {
    let ty = match callee {
        Callee::Record(ty) => ty,
        _ => Ty::INT,
    };
    leaves_out_of(d, ty, callee, args, defaults)
}

/// The same for one that yields a value of this type.
fn leaves_out_of(
    d: &mut Pen<'_>,
    ty: Ty,
    callee: Callee,
    args: Vec<ExprId>,
    defaults: Vec<u32>,
) -> ExprId {
    let call = Call {
        callee,
        args: numbered(args, ArgParam::Param),
        defaults,
        form: CallForm::Plain,
        name: d.w.span(),
    };
    d.expr(ty, ExprKind::Call(call))
}

/// Gives a parameter of a function or a job a default, whose body is still to
/// be drawn.
fn has_default(w: &mut World, def: DefId, param: u32) -> SiteId {
    let span = w.span();
    let site = w.p.site(def, SiteKind::ParamDefault(param), span);
    let mut kind = w.p.program().def(def).kind.clone();
    let signature = match &mut kind {
        crate::hir::DefKind::Function(decl) => &mut decl.signature,
        crate::hir::DefKind::Job(decl) => &mut decl.signature,
        _ => panic!("it has no parameters"),
    };
    signature.params[param as usize].default = ParamDefault::Site(site);
    w.p.set_kind(def, kind);
    site
}

/// A body that is missing may have done anything. So nobody says that a call
/// does nothing which runs it, or is given the function that lacks it. With the
/// body, the same call is refused.
#[test]
fn a_call_that_lacks_a_body_is_let_be() {
    for has_body in [true, false] {
        let mut cases = Cases::new();
        let w = &mut cases.w;
        let one = |d: &mut Pen<'_>| d.int();
        let gone = w.declare("gone", &[], Ty::INT);
        let takes = w.declare("takes", &[Ty::INT], Ty::INT);
        w.draw(takes, |d, _| d.int());
        let of_param = has_default(w, takes, 0);
        // Of two that are left out, only the second is missing.
        let takes_two = w.declare("takes_two", &[Ty::INT, Ty::INT], Ty::INT);
        w.draw(takes_two, |d, _| d.int());
        let of_first = has_default(w, takes_two, 0);
        w.body(BodyOwner::Site(of_first), BodyKind::Default, Ty::INT, |d| {
            d.int()
        });
        let of_second = has_default(w, takes_two, 1);
        let (choice, of_case) = w.choice("Choice");
        let (made, holder) = w.declare_record("Holder");
        let of_field = w.fill_record(made, &[]);
        let nightly = w.declare("nightly", &[Ty::INT], Ty::VOID);
        w.draw(nightly, |d, _| d.nothing());
        let of_job = has_default(w, nightly, 0);
        let looks = w.entry("doers", "look_at", &[], Ty::INT);
        let entry = w.entry("doers", "take", &[Ty::INT], Ty::INT);
        let entry_of_two = w.entry("doers", "take_two", &[Ty::INT, Ty::INT], Ty::INT);
        let default_of = |entry, param| BodyOwner::EntryDefault { entry, param };
        w.body(default_of(entry_of_two, 0), BodyKind::Default, Ty::INT, one);
        let ints = w.p.types_mut().function(&[], Ty::INT);
        let run = w.entry("doers", "run_one", &[ints], Ty::INT);
        let list = w.p.types_mut().list(Ty::INT);
        let changes = w.entry("lists", "drop_by", &[list, ints], Ty::INT);
        let table = w.define("Note");
        w.table(table, [false, false]);
        let row = w.p.types_mut().declared(table, &[]);
        let query = w.p.types_mut().query(row);
        let cond = w.declare("cond", &[row], Ty::BOOL);
        if has_body {
            w.draw(gone, |d, _| d.int());
            w.draw(cond, |d, _| d.yes());
            for (site, ty) in [
                (of_param, Ty::INT),
                (of_second, Ty::INT),
                (of_job, Ty::INT),
                (of_field, Ty::BOOL),
                (of_case, Ty::BOOL),
            ] {
                let owner = BodyOwner::Site(site);
                w.body(owner, BodyKind::Default, ty, |d| match ty {
                    Ty::INT => d.int(),
                    _ => d.yes(),
                });
            }
            for owner in [default_of(entry, 0), default_of(entry_of_two, 1)] {
                w.body(owner, BodyKind::Default, Ty::INT, one);
            }
        }
        let function = |def| Callee::Function {
            def,
            type_args: Vec::new(),
        };
        let library = |entry, job| Callee::Library {
            entry,
            type_args: Vec::new(),
            job,
            choices: Vec::new(),
        };
        cases.case(has_body, |d| d.call_def(gone, Vec::new()));
        cases.case(has_body, |d| {
            leaves_out(d, function(takes), Vec::new(), vec![0])
        });
        cases.case(has_body, |d| {
            leaves_out(d, function(takes_two), Vec::new(), vec![0, 1])
        });
        cases.case(has_body, |d| {
            leaves_out(d, Callee::Record(holder), Vec::new(), vec![0])
        });
        cases.case(has_body, |d| {
            leaves_out_of(d, choice, Callee::Case(0), Vec::new(), vec![0])
        });
        cases.case(has_body, |d| {
            leaves_out(d, library(entry, None), Vec::new(), vec![0])
        });
        cases.case(has_body, |d| {
            leaves_out(d, library(entry_of_two, None), Vec::new(), vec![0, 1])
        });
        cases.case(has_body, |d| {
            let defaults = vec![0];
            let job = GivenJob {
                def: nightly,
                defaults,
            };
            leaves_out(d, library(looks, Some(job)), Vec::new(), Vec::new())
        });
        cases.case(has_body, |d| {
            let name = d.named(gone);
            d.call_entry(run, vec![name], Ty::INT)
        });
        // Of a call that changes a variable, too.
        cases.inside(&[list], |d, params| {
            let given = d.named(gone);
            let call = Call {
                callee: library(changes, None),
                args: vec![Arg {
                    param: ArgParam::Param(1),
                    label: None,
                    value: ArgValue::Expr(given),
                }],
                defaults: Vec::new(),
                form: CallForm::Dot,
                name: d.w.span(),
            };
            let span = d.w.span();
            let place = Place {
                root: PlaceRoot::Local(params[0]),
                root_ty: list,
                steps: Vec::new(),
                root_span: span,
                span,
            };
            let call = d.expr(Ty::INT, ExprKind::Update { place, call });
            let found = has_body.then(|| d.span_of(call));
            (call, found.into_iter().collect())
        });
        cases.case(has_body, |d| {
            let name = d.named(cond);
            d.of_table(table, "where", vec![name], query)
        });
        // Where all is there, the rule goes on.
        cases.case(true, |d| {
            let one = d.int();
            leaves_out(d, function(takes), vec![one], Vec::new())
        });
        cases.case(true, |d| {
            let one = d.int();
            d.call_entry(entry, vec![one], Ty::INT)
        });
        cases.check_unchecked();
    }
}

/// Where the mistake is that a program has besides its idle calls.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Mistake {
    /// There is none.
    None,
    /// An expression was refused, in a function of its own.
    Value,
    /// So was the type of a parameter of a lambda.
    Type,
    /// A function that is somewhere a value has no body.
    Body,
}

/// What is called when a value is called may be any function of its type. One
/// that was refused is not among those that the program has, wherever it stood:
/// nobody says that such a call does nothing. What does not depend on it is
/// refused as ever.
#[test]
fn a_call_of_a_value_is_let_be_if_a_function_may_be_missing() {
    let mistakes = [Mistake::None, Mistake::Value, Mistake::Type, Mistake::Body];
    // The mistake stands before all that it bears on, or behind.
    let all = mistakes.map(|mistake| [(mistake, false), (mistake, true)]);
    for (mistake, is_behind) in all.into_iter().flatten() {
        let is_whole = mistake == Mistake::None;
        let mut cases = Cases::new();
        let w = &mut cases.w;
        let quiet = finds(w, "quiet", |_| Vec::new());
        let ints = w.p.types_mut().function(&[], Ty::INT);
        let all = w.p.types_mut().list(ints);
        let run = w.entry("doers", "run_one", &[ints], Ty::INT);
        let gone = w.declare("gone", &[], Ty::INT);
        if mistake != Mistake::Body {
            w.draw(gone, |d, _| d.int());
        }
        let elsewhere = |w: &mut World| {
            w.plain("elsewhere", |d| {
                let value = match mistake {
                    Mistake::None | Mistake::Body => d.named(gone),
                    Mistake::Value => d.refused(),
                    Mistake::Type => d.lambda_of(&[Ty::ERROR], |d, _| d.int()),
                };
                let (stmt, _) = d.bind(value);
                d.block(vec![Piece::Stmt(stmt)], None)
            });
        };
        if !is_behind {
            elsewhere(w);
        }
        // Of whatever type the function is.
        let bools = w.p.types_mut().function(&[], Ty::BOOL);
        let others = w.p.types_mut().list(bools);
        for ty in [all, others] {
            cases.inside(&[ty], |d, params| {
                let list = d.local(params[0]);
                let value = d.item(list);
                let call = d.call_value(value, Vec::new());
                let found = is_whole.then(|| d.span_of(call));
                (call, found.into_iter().collect())
            });
        }
        // In a lambda that is given.
        cases.inside(&[all], |d, params| {
            let block = d.thunk(|d| {
                let list = d.local(params[0]);
                let value = d.item(list);
                d.call_value(value, Vec::new())
            });
            let call = d.call_entry(run, vec![block], Ty::INT);
            let found = is_whole.then(|| d.span_of(call));
            (call, found.into_iter().collect())
        });
        cases.inside(&[all], |d, params| {
            let list = d.local(params[0]);
            let value = d.item(list);
            let call = d.call_entry(run, vec![value], Ty::INT);
            let found = is_whole.then(|| d.span_of(call));
            (call, found.into_iter().collect())
        });
        // The same is so of what does it somewhere on its way.
        let w = &mut cases.w;
        let list = w.entry("doers", "list", &[], all);
        let calls_any = finds(w, "calls_any", |d| {
            let list = d.call_entry(list, Vec::new(), all);
            let value = d.item(list);
            vec![d.call_value(value, Vec::new())]
        });
        let above = finds(w, "above", |d| vec![d.call_def(calls_any, Vec::new())]);
        let (def, held) = w.declare_record("Held");
        let site = w.fill_record(def, &[]);
        w.draw_default(site, |d| {
            let first = d.call_def(above, Vec::new());
            let yes = d.yes();
            d.with_value(vec![first], Some(yes))
        });
        let decode = w.maker_of_any("json", "decode");
        cases.case(is_whole, |d| d.call_def(calls_any, Vec::new()));
        cases.case(is_whole, |d| d.call_def(above, Vec::new()));
        cases.case(is_whole, |d| d.make_with(decode, held));
        // These say which function it is.
        cases.case(true, |d| d.call_def(quiet, Vec::new()));
        cases.case(true, |d| {
            let name = d.named(quiet);
            d.call_entry(run, vec![name], Ty::INT)
        });
        cases.inside(&[], |d, _| {
            let name = d.named(quiet);
            let (stmt, local) = d.bind(name);
            let value = d.local(local);
            let call = d.call_entry(run, vec![value], Ty::INT);
            let at = vec![d.span_of(call)];
            (d.dropped_after(vec![Piece::Stmt(stmt)], call), at)
        });
        if is_behind {
            elsewhere(&mut cases.w);
        }
        cases.check_unchecked();
    }
}

/// The value of a name, of a list or of a function was refused, and what comes
/// out of it is called or given on. The verifier takes such programs.
#[test]
fn a_refused_value_is_no_idle_function() {
    type Draw = fn(&mut Pen<'_>, DefId) -> (Vec<Piece>, ExprId);
    let ways: [Draw; 4] = [
        // Under a name.
        |d, _| {
            let ty = d.w.p.types_mut().function(&[], Ty::INT);
            let refused = d.refused();
            let (stmt, local) = d.bind_as(ty, refused);
            (vec![stmt], d.local(local))
        },
        // Under a second name.
        |d, _| {
            let ty = d.w.p.types_mut().function(&[], Ty::INT);
            let refused = d.refused();
            let (first, local) = d.bind_as(ty, refused);
            let value = d.local(local);
            let (second, local) = d.bind(value);
            (vec![first, Piece::Stmt(second)], d.local(local))
        },
        // In a list.
        |d, _| {
            let ty = d.w.p.types_mut().function(&[], Ty::INT);
            let all = d.w.p.types_mut().list(ty);
            let refused = d.refused();
            let (stmt, local) = d.bind_as(all, refused);
            let list = d.local(local);
            (vec![stmt], d.item(list))
        },
        // Yielded by a function.
        |d, makes| (Vec::new(), d.call_def(makes, Vec::new())),
    ];
    for (n, way) in ways.into_iter().enumerate() {
        for is_called in [true, false] {
            let mut w = World::new();
            let ints = w.p.types_mut().function(&[], Ty::INT);
            let run = w.entry("doers", "run_one", &[ints], Ty::INT);
            let makes = w.declare("makes", &[], ints);
            w.draw(makes, |d, _| d.refused());
            let user = w.plain("user", |d| {
                let (pieces, value) = way(d, makes);
                let call = match is_called {
                    true => d.call_value(value, Vec::new()),
                    false => d.call_entry(run, vec![value], Ty::INT),
                };
                d.dropped_after(pieces, call)
            });
            assert_eq!(Lab::new(w).idle(user), [], "way {n}, {is_called}");
        }
    }
}

/// What stands for no function runs nothing, so that it was refused is no reason
/// to be silent about the call that is given it.
#[test]
fn a_refused_value_of_another_type_is_no_reason() {
    let mut w = World::new();
    let adds = w.entry("doers", "add_one", &[Ty::INT], Ty::INT);
    let user = w.plain("user", |d| {
        let refused = d.refused();
        let (stmt, local) = d.bind_as(Ty::INT, refused);
        let value = d.local(local);
        let call = d.call_entry(adds, vec![value], Ty::INT);
        d.dropped_after(vec![stmt], call)
    });
    assert_eq!(Lab::new(w).idle(user).len(), 1);
}

/// What the program has where a function is given to another.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Given {
    Lambda,
    Refused,
    /// The name of a function that has no body.
    NoBody,
}

/// A function that is given under a name, and of which nothing is known, counts for
/// nothing, and not as any of its type.
#[test]
fn a_function_that_is_not_known_counts_for_nothing() {
    for given in [Given::Lambda, Given::Refused, Given::NoBody] {
        let mut w = World::new();
        let ints = w.p.types_mut().function(&[], Ty::INT);
        let run = w.entry("doers", "run_one", &[ints], Ty::VOID);
        let gone = w.declare("gone", &[], Ty::INT);
        if given != Given::NoBody {
            w.draw(gone, |d, _| d.int());
        }
        finds(&mut w, "unrelated", |d| {
            vec![d.thunk(|d| {
                let (act, one) = (d.does(Effect::Sh), d.int());
                d.with_value(vec![act], Some(one))
            })]
        });
        let gives = |d: &mut Pen<'_>| {
            let value = match given {
                Given::Lambda => d.thunk(|d| d.int()),
                Given::Refused => d.refused(),
                Given::NoBody => d.named(gone),
            };
            let (stmt, local) = d.bind_as(ints, value);
            let value = d.local(local);
            let call = d.call_entry(run, vec![value], Ty::VOID);
            let yes = d.yes();
            d.block(vec![stmt, Piece::Void(call)], Some(yes))
        };
        w.constant("top", Ty::BOOL, gives);
        w.option("limit", Ty::BOOL, gives);
        w.record("Whole", true, gives);
        let reports = Lab::unchecked(w).check();
        let codes: Vec<String> = reports.iter().map(|one| one.code().to_string()).collect();
        assert!(codes.is_empty(), "{given:?}: {codes:?}");
    }
}

/// The function that an `update` is given has no body, or its value was
/// refused. What others of its type do is none of its business.
#[test]
fn an_update_is_let_be_if_its_function_is_not_known() {
    let step = |w: &mut World| w.p.types_mut().function(&[Ty::INT], Ty::INT);
    let mut w = World::new();
    let ty = step(&mut w);
    let update = w.entry("turns_app", "update", &[ty], Ty::INT);
    let writes = w.declare("writes", &[Ty::INT], Ty::INT);
    w.draw(writes, |d, _| {
        let (act, one) = (d.does(Effect::DbWrite), d.int());
        d.with_value(vec![act], Some(one))
    });
    w.plain("names", |d| {
        let name = d.named(writes);
        d.all(vec![name])
    });
    let gone = w.declare("gone", &[Ty::INT], Ty::INT);
    let mut n = 0;
    let mut user = |w: &mut World, draw: &mut dyn FnMut(&mut Pen<'_>) -> (Vec<Piece>, ExprId)| {
        n += 1;
        let mut at = None;
        w.plain(&format!("user{n}"), |d| {
            let (mut pieces, given) = draw(d);
            at = Some(d.span_of(given));
            let call = d.call_entry(update, vec![given], Ty::INT);
            pieces.push(Piece::Stmt(d.bind(call).0));
            d.block(pieces, None)
        });
        at.expect("it is drawn")
    };
    user(&mut w, &mut |d| (Vec::new(), d.named(gone)));
    for is_named in [true, false] {
        for names in 1..=3 {
            user(&mut w, &mut |d| {
                let value = if is_named { d.named(gone) } else { d.refused() };
                let (stmt, mut local) = d.bind_as(ty, value);
                let mut pieces = vec![stmt];
                for _ in 1..names {
                    let value = d.local(local);
                    let (stmt, next) = d.bind(value);
                    pieces.push(Piece::Stmt(stmt));
                    local = next;
                }
                (pieces, d.local(local))
            });
        }
    }
    // Where it may be `null`, and is tested for that.
    let maybe = w.p.types_mut().nullable(ty);
    user(&mut w, &mut |d| {
        let value = d.named(gone);
        let value = d.nullable(value);
        let (stmt, local) = d.bind_as(maybe, value);
        let value = d.local(local);
        let value = d.expr(ty, ExprKind::Narrow(value));
        let (next, local) = d.bind(value);
        (vec![stmt, Piece::Stmt(next)], d.local(local))
    });
    // The test for `null` is the argument.
    user(&mut w, &mut |d| {
        let refused = d.refused();
        let (stmt, local) = d.bind_as(maybe, refused);
        let value = d.local(local);
        (vec![stmt], d.expr(ty, ExprKind::Narrow(value)))
    });
    // The same of a value that has no name.
    user(&mut w, &mut |d| {
        let refused = d.refused();
        (Vec::new(), d.expr(ty, ExprKind::Narrow(refused)))
    });
    // One whose type nobody knows has another name.
    user(&mut w, &mut |d| {
        let (first, local) = taken_out(d);
        let value = d.local(local);
        let (stmt, local) = d.bind_as(ty, value);
        (vec![first, stmt], d.local(local))
    });
    // It is a parameter whose type was refused.
    let of_param = w.declare("of_param", &[Ty::ERROR], Ty::INT);
    w.draw(of_param, |d, params| {
        let param = d.local(params[0]);
        let (stmt, local) = d.bind_as(ty, param);
        let value = d.local(local);
        let call = d.call_entry(update, vec![value], Ty::INT);
        d.block(vec![stmt], Some(call))
    });
    // In a function that is written inside.
    w.plain("inside", |d| {
        let block = d.thunk(|d| {
            let refused = d.refused();
            let (stmt, local) = d.bind_as(ty, refused);
            let given = d.local(local);
            let call = d.call_entry(update, vec![given], Ty::INT);
            let next = d.bind(call).0;
            d.block(vec![stmt, Piece::Stmt(next)], None)
        });
        d.give("doers", "run", block)
    });
    // It does not cover for another one in the same body.
    let mut beside = None;
    w.plain("beside", |d| {
        let refused = d.refused();
        let (stmt, local) = d.bind_as(ty, refused);
        let given = d.local(local);
        let first = d.call_entry(update, vec![given], Ty::INT);
        let given = d.named(writes);
        beside = Some(d.span_of(given));
        let second = d.call_entry(update, vec![given], Ty::INT);
        let calls = [first, second].map(|call| Piece::Stmt(d.bind(call).0));
        d.block(std::iter::once(stmt).chain(calls).collect(), None)
    });
    let beside = beside.expect("it is drawn");
    // A lambda does what it does, though its parameter was refused.
    let by_lambda = user(&mut w, &mut |d| {
        let value = d.lambda_of(&[Ty::ERROR], |d, _| {
            let (act, one) = (d.does(Effect::Sh), d.int());
            d.with_value(vec![act], Some(one))
        });
        let (stmt, local) = d.bind_as(ty, value);
        (vec![stmt], d.local(local))
    });
    // So does a function with a name.
    let odd = w.declare("odd", &[Ty::ERROR], Ty::INT);
    w.draw(odd, |d, _| {
        let (act, one) = (d.does(Effect::Sh), d.int());
        d.with_value(vec![act], Some(one))
    });
    let by_odd_name = user(&mut w, &mut |d| {
        let value = d.named(odd);
        let (stmt, local) = d.bind_as(ty, value);
        (vec![stmt], d.local(local))
    });
    // The type of a `let` that has none of its own has the mistake too.
    let by_odd_let = user(&mut w, &mut |d| {
        let value = d.named(odd);
        let (stmt, local) = d.bind(value);
        (vec![Piece::Stmt(stmt)], d.local(local))
    });
    let entry = w.entry("turns_app", "odd", &[Ty::ERROR], Ty::INT);
    w.change(entry, |info| {
        info.effects = [Effect::Sh].into_iter().collect()
    });
    let by_entry_let = user(&mut w, &mut |d| {
        let value = d.named_entry(entry);
        let (stmt, local) = d.bind(value);
        (vec![Piece::Stmt(stmt)], d.local(local))
    });
    let by_lambda_let = user(&mut w, &mut |d| {
        let value = d.lambda_of(&[Ty::ERROR], |d, _| {
            let (act, one) = (d.does(Effect::Sh), d.int());
            d.with_value(vec![act], Some(one))
        });
        let (first, local) = d.bind(value);
        let value = d.local(local);
        let (second, local) = d.bind(value);
        let stmts = [first, second].map(Piece::Stmt);
        (stmts.into(), d.local(local))
    });
    // Out of a list it may be any of its type, whatever became of the list.
    let all = w.p.types_mut().list(ty);
    let from_list = user(&mut w, &mut |d| {
        let refused = d.refused();
        let (stmt, local) = d.bind_as(all, refused);
        let list = d.local(local);
        (vec![stmt], d.item(list))
    });
    // A `var` may have got another value.
    let from_var = user(&mut w, &mut |d| {
        let name = d.w.name("x");
        let refused = d.refused();
        let local = d.b.local(name.symbol, ty, name.span, LocalOrigin::Var);
        let stmt = d.stmt(StmtKind::Var {
            local,
            ty: None,
            value: refused,
        });
        (vec![Piece::Stmt(stmt)], d.local(local))
    });
    // And one that is known does what it does.
    let by_name = user(&mut w, &mut |d| {
        let value = d.named(writes);
        let (stmt, local) = d.bind(value);
        (vec![Piece::Stmt(stmt)], d.local(local))
    });
    let reports = Lab::unchecked(w).check();
    let places: Vec<_> = reports.iter().map(ryo_base::Diagnostic::span).collect();
    assert_eq!(
        places,
        [
            beside,
            by_lambda,
            by_odd_name,
            by_odd_let,
            by_entry_let,
            by_lambda_let,
            from_list,
            from_var,
            by_name
        ],
        "{:?}",
        said(&reports)
    );
}
