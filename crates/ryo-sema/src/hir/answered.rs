//! Where the node stands that makes a response of a result (§13.1 and §13.2):
//! each program has one place for it, and is here beside those with the node in
//! another.

use super::refused::{World, arg, at, call, int, nothing};
use super::*;
use crate::ty::{
    EntryRef, LibraryPart, Name, Param, ParamDefault, ParamForm, ParamOwner, ResultType, Signature,
    Ty, TypeParam, TypeParamDecl, TypeRef,
};
use ryo_base::Span;

/// What the body of the route is made with.
struct Answer {
    w: World,
    b: BodyBuilder,
    span: Span,
    /// The type `Response`.
    response: Ty,
}

impl Answer {
    fn x(&mut self, ty: Ty, kind: ExprKind) -> ExprId {
        self.b.expr(ty, self.span, kind)
    }

    fn int(&mut self) -> ExprId {
        int(&mut self.b, self.span)
    }

    fn block(&mut self, ty: Ty, stmts: Vec<StmtKind>, value: Option<ExprId>) -> ExprId {
        let stmts = stmts.into_iter().map(|kind| self.b.stmt(self.span, kind));
        let stmts = stmts.collect();
        self.x(ty, ExprKind::Block(Block { stmts, value }))
    }

    /// A value, or what stands without one, as a response.
    fn answer(&mut self, row: ResultRow, operand: Option<ExprId>) -> ExprId {
        let conversion = ResultConversion {
            operand,
            row,
            effects: None,
            can_wait: None,
        };
        self.x(self.response, ExprKind::ResultConversion(conversion))
    }

    /// `name(value, 1)`, a function of the library like `respond`, where `T` is
    /// `ty`.
    fn call(&mut self, name: &str, ty: Ty, value: ExprId) -> ExprId {
        let status = self.int();
        let part = self.w.push.part;
        self.call_of(part, name, ty, [value, status])
    }

    fn call_of(
        &mut self,
        part: LibraryPart,
        name: &str,
        ty: Ty,
        [value, status]: [ExprId; 2],
    ) -> ExprId {
        let entry = EntryRef {
            part,
            name: self.w.name(name),
            overload: 0,
        };
        let own = Name {
            symbol: self.w.name("T"),
            span: self.span,
        };
        let param = self.w.p.types_mut().param(TypeParam {
            owner: ParamOwner::Entry(entry),
            index: 0,
            name: own.symbol,
        });
        let signature = Signature {
            type_params: vec![TypeParamDecl {
                name: own,
                bound: None,
            }],
            params: [param, Ty::INT]
                .map(|ty| Param {
                    name: own,
                    form: ParamForm::Value(ty),
                    type_span: self.span,
                    default: ParamDefault::None,
                })
                .to_vec(),
            result: ResultType::Written(TypeRef {
                ty: self.response,
                span: self.span,
            }),
        };
        let implementation = Implementation::Native;
        self.w.p.entry(
            entry,
            LibraryEntry {
                signature,
                implementation,
            },
        );
        let callee = self.w.library(entry, vec![ty], Vec::new());
        let args = vec![arg(0, value), arg(1, status)];
        self.x(self.response, call(callee, args, Vec::new()))
    }

    /// The four that hand on what is in them, each with `branch` for every
    /// value in it.
    fn made_of(
        &mut self,
        form: &str,
        ty: Ty,
        mut branch: impl FnMut(&mut Answer) -> ExprId,
    ) -> ExprId {
        let one = branch(self);
        if form == "block" {
            return self.block(ty, Vec::new(), Some(one));
        }
        let other = branch(self);
        let kind = match form {
            "if" => ExprKind::If {
                cond: self.x(Ty::ERROR, ExprKind::Error(Vec::new())),
                then: one,
                otherwise: Some(other),
            },
            "match" => {
                let subject = self.int();
                let arms = [one, other].map(|body| Arm {
                    pat: self.b.pat(Ty::INT, self.span, PatKind::Wildcard),
                    guard: None,
                    body,
                    span: self.span,
                });
                let arms = arms.to_vec();
                ExprKind::Match { subject, arms }
            }
            "catch" => ExprKind::Catch {
                operand: one,
                handler: Handler::All {
                    error: None,
                    body: other,
                },
            },
            _ => unreachable!("{form}"),
        };
        self.x(ty, kind)
    }
}

const FORMS: [&str; 4] = ["block", "if", "match", "catch"];

/// What refuses the world with this body of its route. `make` yields the
/// result, which stands at the end.
fn verdict(make: impl FnOnce(&mut Answer) -> ExprId) -> Vec<HirError> {
    let mut w = World::new();
    let response = w.response;
    let response = w.p.types_mut().declared(response, &[]);
    let (owner, span) = (BodyOwner::Def(w.route), w.at(14));
    let mut a = Answer {
        w,
        b: BodyBuilder::new(owner, BodyKind::Route, span),
        span,
        response,
    };
    let last = make(&mut a);
    let ty = a.b.exprs()[last].ty;
    let root = a.block(ty, Vec::new(), Some(last));
    let Answer { mut w, b, .. } = a;
    let body = b.finish(root, response, w.p.types()).unwrap();
    w.p.body(body);
    w.finish(None).err().unwrap_or_default()
}

/// The program is refused, for types that do not follow alone.
fn is_refused(found: &[HirError]) -> bool {
    let is_type = |error: &HirError| matches!(error, HirError::WrongType { .. });
    !found.is_empty() && found.iter().all(is_type)
}

/// Each branch at a result position is one itself, and is converted by the row
/// for its own type (§13.1).
#[test]
fn a_result_is_converted_in_each_branch() {
    for form in FORMS {
        for returned in [false, true] {
            let what = format!("{form}, returned: {returned}");
            let place = |a: &mut Answer, value: ExprId| {
                if returned {
                    a.block(Ty::NEVER, vec![StmtKind::Return(Some(value))], None)
                } else {
                    value
                }
            };
            let inside = verdict(|a| {
                let value = a.made_of(form, a.response, |a| {
                    let value = a.int();
                    a.answer(ResultRow::Data, Some(value))
                });
                place(a, value)
            });
            assert_eq!(inside, [], "{what}");
            let mut whole = None;
            let around = verdict(|a| {
                let value = a.made_of(form, Ty::INT, Answer::int);
                let value = a.answer(ResultRow::Data, Some(value));
                whole = Some(value);
                place(a, value)
            });
            let [HirError::WrongType { at: found, .. }] = around[..] else {
                panic!("{what}: {around:?}")
            };
            assert_eq!(found.node, at(whole.unwrap()).node, "{what}");
        }
    }
}

/// What `respond` and `created` are given is one value of one type, which is
/// their type argument, and is converted as a whole (§13.2).
#[test]
fn what_is_given_for_a_response_is_converted_as_a_whole() {
    for form in FORMS {
        for name in ["respond", "created"] {
            let around = verdict(|a| {
                let value = a.made_of(form, Ty::INT, Answer::int);
                let value = a.answer(ResultRow::Data, Some(value));
                let made = a.call(name, Ty::INT, value);
                a.answer(ResultRow::Response, Some(made))
            });
            assert_eq!(around, [], "{name}, {form}");
            // Nor does it go inside where the type argument follows it.
            for changed in [false, true] {
                let inside = verdict(|a| {
                    let value = a.made_of(form, a.response, |a| {
                        let value = a.int();
                        a.answer(ResultRow::Data, Some(value))
                    });
                    let ty = if changed { a.response } else { Ty::INT };
                    let made = a.call(name, ty, value);
                    a.answer(ResultRow::Response, Some(made))
                });
                assert!(is_refused(&inside), "{name}, {form}: {inside:?}");
            }
        }
    }
}

/// A result with its conversion, and in the wrong program with one where none
/// belongs or without the one that does.
type Case = (&'static str, fn(&mut Answer, bool) -> ExprId);

const CASES: &[Case] = &[
    ("around an if without else, and not in it", |a, wrong| {
        let cond = a.x(Ty::ERROR, ExprKind::Error(Vec::new()));
        let then = if wrong {
            let nothing = a.answer(ResultRow::Void, None);
            a.block(a.response, Vec::new(), Some(nothing))
        } else {
            nothing(&mut a.b, a.span)
        };
        let otherwise = None;
        let kind = ExprKind::If {
            cond,
            then,
            otherwise,
        };
        if wrong {
            return a.x(a.response, kind);
        }
        let whole = a.x(Ty::VOID, kind);
        a.answer(ResultRow::Void, Some(whole))
    }),
    ("after the last statement, and not around it", |a, wrong| {
        let cond = a.x(Ty::ERROR, ExprKind::Error(Vec::new()));
        let body = nothing(&mut a.b, a.span);
        let stmts = vec![StmtKind::While { cond, body }];
        if wrong {
            let block = a.block(Ty::VOID, stmts, None);
            return a.answer(ResultRow::Void, Some(block));
        }
        let nothing = a.answer(ResultRow::Void, None);
        a.block(a.response, stmts, Some(nothing))
    }),
    ("never around what yields nothing", |a, wrong| {
        let thrown = a.x(Ty::ERROR, ExprKind::Error(Vec::new()));
        let never = a.x(Ty::NEVER, ExprKind::Throw(thrown));
        if wrong {
            return a.answer(ResultRow::Data, Some(never));
        }
        never
    }),
    ("once", |a, wrong| {
        let value = a.int();
        let value = a.answer(ResultRow::Data, Some(value));
        if wrong {
            return a.answer(ResultRow::Response, Some(value));
        }
        value
    }),
    ("around what another function is given", |a, wrong| {
        let mut value = a.int();
        if wrong {
            value = a.answer(ResultRow::Data, Some(value));
        }
        let made = a.call("other", Ty::INT, value);
        a.answer(ResultRow::Response, Some(made))
    }),
    ("around what is given, which has a value", |a, wrong| {
        // Only the `void` of a result position goes without.
        let (ty, given) = if wrong {
            (a.response, a.answer(ResultRow::Void, None))
        } else {
            let value = a.int();
            (Ty::INT, a.answer(ResultRow::Data, Some(value)))
        };
        let made = a.call("respond", ty, given);
        a.answer(ResultRow::Response, Some(made))
    }),
    (
        "around the first that is given, and no other",
        |a, wrong| {
            let (value, mut status) = (a.int(), a.int());
            let value = a.answer(ResultRow::Data, Some(value));
            if wrong {
                status = a.answer(ResultRow::Data, Some(status));
            }
            let part = a.w.push.part;
            let made = a.call_of(part, "respond", Ty::INT, [value, status]);
            a.answer(ResultRow::Response, Some(made))
        },
    ),
    ("not around what one of a module is given", |a, wrong| {
        let (mut value, status) = (a.int(), a.int());
        if wrong {
            value = a.answer(ResultRow::Data, Some(value));
        }
        let part = LibraryPart::Module(a.w.name("mail"));
        let made = a.call_of(part, "respond", Ty::INT, [value, status]);
        a.answer(ResultRow::Response, Some(made))
    }),
    (
        "around a result, and not around what is held",
        |a, wrong| {
            let mut value = a.int();
            let mut ty = Ty::INT;
            if wrong {
                (value, ty) = (a.answer(ResultRow::Data, Some(value)), a.response);
            }
            let pat = a.b.pat(ty, a.span, PatKind::Wildcard);
            let ty = None;
            let held = StmtKind::Let { pat, ty, value };
            let last = a.int();
            let last = a.answer(ResultRow::Data, Some(last));
            a.block(a.response, vec![held], Some(last))
        },
    ),
    ("not around what nothing uses", |a, wrong| {
        let mut value = a.int();
        if wrong {
            value = a.answer(ResultRow::Data, Some(value));
        }
        let last = a.int();
        let last = a.answer(ResultRow::Data, Some(last));
        a.block(a.response, vec![StmtKind::Expr(value)], Some(last))
    }),
];

#[test]
fn a_conversion_to_a_response_has_no_other_place() {
    for &(what, make) in CASES {
        assert_eq!(verdict(|a| make(a, false)), [], "{what}");
        let found = verdict(|a| make(a, true));
        assert!(is_refused(&found), "{what}: {found:?}");
    }
}

/// The body of a lambda that yields nothing is no such place either. The node
/// is refused there for where it stands and once more for its type, as a
/// response is not `void`.
#[test]
fn what_a_lambda_discards_is_no_response() {
    let with = |answered: bool| {
        let mut body = None;
        let found = verdict(|a| {
            let value = a.int();
            let inside = if answered {
                a.answer(ResultRow::Data, Some(value))
            } else {
                let kind = ExprKind::Convert {
                    operand: value,
                    conversion: Conversion::Discard,
                };
                a.x(Ty::VOID, kind)
            };
            body = Some(inside);
            let lambda = a.b.lambda(Vec::new(), inside, Ty::VOID, a.span);
            let ty = a.w.p.types_mut().function(&[], Ty::VOID);
            let lambda = a.x(ty, ExprKind::Lambda(lambda));
            let last = a.int();
            let last = a.answer(ResultRow::Data, Some(last));
            a.block(a.response, vec![StmtKind::Expr(lambda)], Some(last))
        });
        (found, at(body.unwrap()).node)
    };
    assert_eq!(with(false).0, []);
    let (found, body) = with(true);
    let is_it =
        |error: &HirError| matches!(error, HirError::WrongType { at, .. } if at.node == body);
    assert!(found.len() == 2 && found.iter().all(is_it), "{found:?}");
}
