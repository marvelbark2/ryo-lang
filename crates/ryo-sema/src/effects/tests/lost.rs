//! What is given where a function is expected, and of which nothing is known: it
//! was refused, or it names a function without a body. Somebody has reported that
//! already, and nothing else follows from it.

use super::idle_calls::finds;
use super::lab::{Lab, said};
use super::tree::{Pen, Piece, World, numbered};
use crate::calls::{Act, Doer, Gaps, Order, Place, Unit};
use crate::effects;
use crate::hir::{
    Arg, ArgParam, ArgValue, Callee, ContextRef, Conversion, ExprId, ExprKind, FieldPat, LocalId,
    LocalOrigin, NameRef, Node, PatKind, StmtKind, Verb,
};
use crate::ty::{DefId, Ty};
use ryo_sig::Effect;

/// The functions of a program in which one does something that is given nowhere.
struct Functions {
    /// It has no body.
    gone: DefId,
    good: DefId,
    /// The type of both, and of the one that does something.
    ty: Ty,
}

impl Functions {
    fn of(w: &mut World) -> Functions {
        let gone = w.declare("gone", &[], Ty::INT);
        let good = w.declare("good", &[], Ty::INT);
        w.draw(good, |d, _| d.int());
        finds(w, "unrelated", |d| {
            vec![d.thunk(|d| {
                let (act, one) = (d.does(Effect::Sh), d.int());
                d.with_value(vec![act], Some(one))
            })]
        });
        let ty = w.p.types_mut().function(&[], Ty::INT);
        Functions { gone, good, ty }
    }
}

/// Statements, and the value that is given behind them.
type Drawn = (Vec<Piece>, ExprId);
type Draw = fn(&mut Pen<'_>, &Functions) -> Drawn;

fn under_a_name(d: &mut Pen<'_>, ty: Ty, value: ExprId) -> Drawn {
    let (stmt, local) = d.bind_as(ty, value);
    (vec![stmt], d.local(local))
}

/// `let { f } = …`, of something that was refused, and `f`, of which not even the
/// type is known.
pub(super) fn taken_out(d: &mut Pen<'_>) -> (Piece, LocalId) {
    let name = d.w.name("f");
    let local =
        d.b.local(name.symbol, Ty::ERROR, name.span, LocalOrigin::Let);
    let pat = d.b.pat(Ty::ERROR, name.span, PatKind::Bind(local));
    let fields = vec![FieldPat { name, pat }];
    let pat = d.b.pat(Ty::ERROR, name.span, PatKind::Record(fields));
    let value = d.refused();
    let ty = None;
    (Piece::Stmt(d.stmt(StmtKind::Let { pat, ty, value })), local)
}

/// `var f = …` of something that was refused.
fn variable(d: &mut Pen<'_>, ty: Ty) -> (Piece, LocalId) {
    let name = d.w.name("f");
    let local = d.b.local(name.symbol, ty, name.span, LocalOrigin::Var);
    let value = d.refused();
    let stmt = d.stmt(StmtKind::Var {
        local,
        ty: None,
        value,
    });
    (Piece::Stmt(stmt), local)
}

const LOST: [(&str, Draw); 18] = [
    ("a name", |d, all| (Vec::new(), d.named(all.gone))),
    ("a name behind a test for null", |d, all| {
        let name = d.named(all.gone);
        (Vec::new(), d.expr(all.ty, ExprKind::Narrow(name)))
    }),
    ("a name where it may be null", |d, all| {
        let name = d.named(all.gone);
        (Vec::new(), d.nullable(name))
    }),
    ("a refused value", |d, _| (Vec::new(), d.refused())),
    ("a refused value behind a test for null", |d, all| {
        let refused = d.refused();
        (Vec::new(), d.expr(all.ty, ExprKind::Narrow(refused)))
    }),
    ("a refused value where it may be null", |d, _| {
        let refused = d.refused();
        let ty = d.w.p.types_mut().nullable(Ty::ERROR);
        (Vec::new(), d.convert(refused, Conversion::Nullable, ty))
    }),
    ("a let of a name", |d, all| {
        let name = d.named(all.gone);
        under_a_name(d, all.ty, name)
    }),
    ("a let of a refused value", |d, all| {
        let refused = d.refused();
        under_a_name(d, all.ty, refused)
    }),
    ("a let without a type", |d, _| {
        let refused = d.refused();
        under_a_name(d, Ty::ERROR, refused)
    }),
    ("a let of a let", |d, all| {
        let refused = d.refused();
        let (mut stmts, first) = under_a_name(d, all.ty, refused);
        let (more, second) = under_a_name(d, all.ty, first);
        stmts.extend(more);
        (stmts, second)
    }),
    ("a let that is tested for null", |d, all| {
        let maybe = d.w.p.types_mut().nullable(all.ty);
        let name = d.named(all.gone);
        let name = d.nullable(name);
        let (stmts, local) = under_a_name(d, maybe, name);
        (stmts, d.expr(all.ty, ExprKind::Narrow(local)))
    }),
    ("a field of what was refused", |d, _| {
        let (stmt, local) = taken_out(d);
        (vec![stmt], d.local(local))
    }),
    ("a let of such a field", |d, all| {
        let (first, local) = taken_out(d);
        let value = d.local(local);
        let (mut stmts, second) = under_a_name(d, all.ty, value);
        stmts.insert(0, first);
        (stmts, second)
    }),
    ("a let of a let whose type was refused", |d, all| {
        let makes = d.w.declare("makes", &[], all.ty);
        let made = d.call_def(makes, Vec::new());
        let (mut stmts, first) = under_a_name(d, Ty::ERROR, made);
        let (more, second) = under_a_name(d, all.ty, first);
        stmts.extend(more);
        (stmts, second)
    }),
    ("a var without a type", |d, _| {
        let (stmt, local) = variable(d, Ty::ERROR);
        (vec![stmt], d.local(local))
    }),
    ("a let that a lambda follows", |d, all| {
        let refused = d.refused();
        let (mut stmts, local) = under_a_name(d, all.ty, refused);
        let block = d.thunk(|d| d.nothing());
        stmts.push(Piece::Void(d.give("doers", "run", block)));
        (stmts, local)
    }),
    ("the first of two lets", |d, all| {
        let refused = d.refused();
        let (mut stmts, first) = under_a_name(d, all.ty, refused);
        let refused = d.refused();
        stmts.push(d.bind_as(all.ty, refused).0);
        (stmts, first)
    }),
    ("a let of a value with a mistake in its type", |d, all| {
        let odd = d.w.p.types_mut().function(&[Ty::ERROR], Ty::INT);
        let makes = d.w.declare("makes", &[], odd);
        let made = d.call_def(makes, Vec::new());
        under_a_name(d, all.ty, made)
    }),
];

const KNOWN: [(&str, Draw, bool); 5] = [
    ("a lambda", |d, _| (Vec::new(), d.thunk(|d| d.int())), false),
    ("a name", |d, all| (Vec::new(), d.named(all.good)), false),
    (
        "a name behind a test for null",
        |d, all| {
            let name = d.named(all.good);
            (Vec::new(), d.expr(all.ty, ExprKind::Narrow(name)))
        },
        false,
    ),
    (
        "a let of a lambda",
        |d, all| {
            let lambda = d.thunk(|d| d.int());
            under_a_name(d, all.ty, lambda)
        },
        true,
    ),
    (
        "a let of a name",
        |d, all| {
            let name = d.named(all.good);
            under_a_name(d, all.ty, name)
        },
        true,
    ),
];

/// Who is given a function.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Taker {
    Library,
    /// A function that the program declares.
    Own,
    /// The same one, under the name of a `let`.
    Value,
}

/// A function of which nothing is known counts for nothing where it is given, and
/// whoever gives it is told that something is missing, be it a lambda inside of
/// the function in which the name was made. It may wait like any other. One that
/// is known counts as itself.
#[test]
fn a_lost_function_is_some_value() {
    let lost = LOST.map(|(name, draw)| (name, draw, None));
    let known = KNOWN.map(|(name, draw, is_named)| (name, draw, Some(is_named)));
    for (name, draw, known) in lost.into_iter().chain(known) {
        for taker in [Taker::Library, Taker::Own, Taker::Value] {
            for in_lambda in [false, true] {
                let what = format!("{name}, {taker:?}, {in_lambda}");
                given_to(taker, in_lambda, draw, known, &what);
            }
        }
    }
}

/// Draws a function that gives the value to the taker, by itself or in a lambda,
/// and looks at what is said of that call. `known` is `None` for a function of
/// which nothing is known, and says of another whether it has a name by a `let`.
fn given_to(taker: Taker, in_lambda: bool, draw: Draw, known: Option<bool>, what: &str) {
    let mut w = World::new();
    let all = Functions::of(&mut w);
    let run = w.entry("doers", "run_one", &[all.ty], Ty::VOID);
    // Whether it may be `null` makes no difference for a function that the
    // program declares.
    let maybe = w.p.types_mut().nullable(all.ty);
    let own = w.declare("own", &[maybe], Ty::VOID);
    w.draw(own, |d, _| d.nothing());
    let takes = w.p.types_mut().function(&[maybe], Ty::VOID);
    let mut call = None;
    let user = w.plain("user", |d| {
        let (mut pieces, value) = draw(d, &all);
        let callee = (taker == Taker::Value).then(|| {
            let own = d.named(own);
            let (stmt, local) = d.bind_as(takes, own);
            pieces.push(stmt);
            d.local(local)
        });
        let mut give = |d: &mut Pen<'_>| {
            let given = match (taker, callee) {
                (Taker::Library, _) => d.call_entry(run, vec![value], Ty::VOID),
                (_, Some(callee)) => d.call_value(callee, vec![value]),
                (_, None) => d.call_def(own, vec![value]),
            };
            call = Some(given);
            given
        };
        pieces.push(Piece::Void(match in_lambda {
            true => {
                let block = d.thunk(give);
                d.give("doers", "run", block)
            }
            false => give(d),
        }));
        d.block(pieces, None)
    });
    let lab = Lab::unchecked(w);
    let calls = lab.calls();
    let id = lab.body(user);
    let body = lab.program.body(id);
    let call = Node::Expr(call.expect("it is drawn"));
    let lambdas = body.lambdas().ids().map(|lambda| Unit::Lambda(id, lambda));
    let mut units = lambdas.chain([Unit::Body(id)]);
    let unit = units.find(|&unit| calls.unit_nodes(unit).contains(&call));
    let unit = unit.expect("it is somewhere");
    assert_eq!(matches!(unit, Unit::Lambda(..)), in_lambda);

    let given = calls.acts(id, call).iter().filter_map(|act| match act {
        Act::Given { place, what } => Some((*place, what.clone())),
        _ => None,
    });
    let given: Vec<(Place, Doer<'_>)> = given.collect();
    let place = match taker {
        Taker::Library => Place::Library,
        Taker::Own | Taker::Value => Place::Handed,
    };
    let gaps = Gaps::of(&calls, &Order::of(&calls));
    assert_eq!(gaps.contains(unit), known.is_none(), "{what}");
    assert_eq!(
        effects::within(&calls, id, call).to_string(),
        "none",
        "{what}"
    );
    let Some(is_named) = known else {
        assert_eq!(given, [(place, Doer::Value)], "{what}");
        assert!(effects::can_wait(&calls, id, call), "{what}");
        return;
    };
    assert!(
        matches!(given[0], (at, Doer::Unit(_)) if at == place),
        "{what}"
    );
    let rest = if is_named {
        &[(place, Doer::Value)][..]
    } else {
        &[]
    };
    assert_eq!(given[1..], *rest, "{what}");
}

/// Nobody says of a call that it does nothing if nothing is known of what it is
/// given. With a function that is known and does nothing, it is refused.
#[test]
fn a_call_that_is_given_a_lost_function_is_let_be() {
    let lost = LOST.map(|(name, draw)| (name, draw, 0));
    let known = KNOWN.map(|(name, draw, _)| (name, draw, 1));
    for (name, draw, expected) in lost.into_iter().chain(known) {
        for by_library in [true, false] {
            let mut w = World::new();
            let all = Functions::of(&mut w);
            let run = w.entry("doers", "run_one", &[all.ty], Ty::INT);
            let maybe = w.p.types_mut().nullable(all.ty);
            let own = w.declare("own", &[maybe], Ty::INT);
            w.draw(own, |d, _| d.int());
            let user = w.plain("user", |d| {
                let (pieces, value) = draw(d, &all);
                let call = match by_library {
                    true => d.call_entry(run, vec![value], Ty::INT),
                    false => d.call_def(own, vec![value]),
                };
                d.dropped_after(pieces, call)
            });
            let found = Lab::unchecked(w).idle(user).len();
            assert_eq!(found, expected, "{name}, {by_library}");
        }
    }
}

/// What was refused is no function where none is expected, or where nobody runs
/// what is given. So the call does not wait for it. That of a function value may
/// wait whatever it is given.
#[test]
fn what_was_refused_is_no_function_everywhere() {
    let mut w = World::new();
    let all = Functions::of(&mut w);
    let maybe = w.p.types_mut().nullable(all.ty);
    let adds = w.entry("doers", "add_one", &[Ty::INT], Ty::INT);
    let keeps = w.entry("doers", "keep", &[maybe], Ty::INT);
    let takes = w.declare("takes", &[Ty::INT], Ty::INT);
    w.draw(takes, |d, _| d.int());
    let (def, record) = w.declare_record("Holder");
    w.fill_record(def, &[all.ty]);
    let who = w.context("who");
    w.draw_context(who, |d| d.yes());
    let none = w.declare("none", &[], Ty::INT);
    w.draw(none, |d, _| d.int());
    let mut nodes = Vec::new();
    let user = w.plain("user", |d| {
        for entry in [adds, keeps] {
            let refused = d.refused();
            nodes.push(d.call_entry(entry, vec![refused], Ty::INT));
        }
        let refused = d.refused();
        nodes.push(d.call_def(takes, vec![refused]));
        let refused = d.refused();
        let args = numbered(vec![refused], ArgParam::Param);
        nodes.push(d.call(record, Callee::Record(record), args));
        // The value of a context.
        let refused = d.refused();
        let callee = Callee::Function {
            def: none,
            type_args: Vec::new(),
        };
        let args = vec![Arg {
            param: ArgParam::Context(ContextRef::Def(who)),
            label: None,
            value: ArgValue::Expr(refused),
        }];
        nodes.push(d.call(Ty::INT, callee, args));
        let name = d.named(takes);
        let refused = d.refused();
        nodes.push(d.call_value(name, vec![refused]));
        d.all(nodes.clone())
    });
    let of_value = nodes.len() - 1;
    let lab = Lab::unchecked(w);
    let calls = lab.calls();
    let id = lab.body(user);
    for (n, node) in nodes.into_iter().map(Node::Expr).enumerate() {
        let mut acts = calls.acts(id, node).iter();
        assert!(!acts.any(|act| matches!(act, Act::Given { .. })), "{n}");
        assert_eq!(effects::can_wait(&calls, id, node), n == of_value, "{n}");
    }
}

/// Only what is given is known to be lost. Who calls a name, what a variable or a
/// list has and what a function yields count by the type, as they do where nothing
/// was refused (§10.3(4)).
#[test]
fn what_may_be_any_function_is_so_beside_a_mistake() {
    let called = |d: &mut Pen<'_>, (mut pieces, value): Drawn| {
        let call = d.call_value(value, Vec::new());
        pieces.push(Piece::Stmt(d.bind(call).0));
        pieces
    };
    let ways: [(&str, Draw, bool, bool); 7] = [
        (
            "given",
            |d, all| {
                let refused = d.refused();
                under_a_name(d, all.ty, refused)
            },
            false,
            false,
        ),
        (
            "called",
            |d, all| {
                let refused = d.refused();
                under_a_name(d, all.ty, refused)
            },
            true,
            true,
        ),
        (
            "called, without a body",
            |d, all| {
                let name = d.named(all.gone);
                under_a_name(d, all.ty, name)
            },
            true,
            true,
        ),
        (
            "a variable",
            |d, all| {
                let (stmt, local) = variable(d, all.ty);
                (vec![stmt], d.local(local))
            },
            false,
            true,
        ),
        (
            "an item",
            |d, all| {
                let list = d.w.p.types_mut().list(all.ty);
                let refused = d.refused();
                let (stmts, list) = under_a_name(d, list, refused);
                (stmts, d.item(list))
            },
            false,
            true,
        ),
        (
            "what a function yields",
            |d, all| {
                let makes = d.w.declare("makes", &[], all.ty);
                (Vec::new(), d.call_def(makes, Vec::new()))
            },
            false,
            true,
        ),
        (
            "a let of what a function yields",
            |d, all| {
                let makes = d.w.declare("makes", &[], all.ty);
                let made = d.call_def(makes, Vec::new());
                under_a_name(d, all.ty, made)
            },
            false,
            true,
        ),
    ];
    for (name, draw, is_called, is_any) in ways {
        let mut w = World::new();
        let all = Functions::of(&mut w);
        let run = w.entry("doers", "run_one", &[all.ty], Ty::VOID);
        w.constant("top", Ty::BOOL, |d| {
            let drawn = draw(d, &all);
            let pieces = match is_called {
                true => called(d, drawn),
                false => {
                    let (mut pieces, value) = drawn;
                    let call = d.call_entry(run, vec![value], Ty::VOID);
                    pieces.push(Piece::Void(call));
                    pieces
                }
            };
            let yes = d.yes();
            d.block(pieces, Some(yes))
        });
        let reports = said(&Lab::unchecked(w).check());
        assert_eq!(reports.len(), usize::from(is_any), "{name}: {reports:?}");
        let is_told = |report: &String| report.contains("cannot do this there: sh\n");
        assert!(reports.iter().all(is_told), "{name}: {reports:?}");
    }
}

/// Every `client` function talks to somebody, so one is known by its name, also
/// if there is a mistake in its type.
#[test]
fn a_client_function_is_known_whatever_its_type() {
    let mut w = World::new();
    let ty = w.p.types_mut().function(&[Ty::INT], Ty::INT);
    let odd = w.p.types_mut().function(&[Ty::ERROR], Ty::INT);
    let update = w.entry("turns_app", "update", &[ty], Ty::INT);
    let client = w.client(None, &[(Verb::Get, None)])[0];
    w.plain("user", |d| {
        let name = d.expr(odd, ExprKind::Name(NameRef::ClientFn(client)));
        let (mut pieces, given) = under_a_name(d, ty, name);
        let call = d.call_entry(update, vec![given], Ty::INT);
        pieces.push(Piece::Stmt(d.bind(call).0));
        d.block(pieces, None)
    });
    let reports = Lab::unchecked(w).check();
    let codes: Vec<String> = reports.iter().map(|r| r.code().to_string()).collect();
    assert_eq!(codes, ["EFF0003"]);
}
