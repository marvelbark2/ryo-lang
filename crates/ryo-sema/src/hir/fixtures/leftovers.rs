//! The bodies of the program with errors.

use super::pen::{Pen, args};
use super::{Fixture, LIBRARY};
use crate::hir::{ExprId, ProgramBuilder};
use crate::ty::Ty;

pub(super) fn build(builder: ProgramBuilder) -> Fixture {
    let main = [("main.ryo", include_str!("leftovers/main.ryo"))];
    let pen = Pen::new(builder, LIBRARY, &[("leftovers", "1", &[("", &main)])]);
    inserts(&pen);
    broken(&pen);
    odd(&pen);
    pen.finish("leftovers", &[])
}

/// An insert with a key that the program gives, and one without.
fn inserts(p: &Pen) {
    for (name, table, field) in [("keep", "Word", "text"), ("hold", "Thing", "name")] {
        p.body(name, |p| {
            let row = |p: &Pen| p.row(p.k("{"), table, vec![p.r1(field)]);
            p.b1(p.k("{"), p.op(p.tab(table), p.n("insert"), args![row(p)]))
        });
    }
}

fn broken(p: &Pen) {
    p.body("front", |p| p.b1(p.k("{"), p.s("\"here\"")));
    p.body("get /lost", |p| p.bad("lost", vec![]));
    p.body("broken", |p| {
        p.call_bad(p.bad("missing", vec![]), vec![p.num("1")])
    });
    p.body("guess", |p| {
        p.block(
            p.k("{"),
            vec![
                p.let_(p.k("let"), p.n("c"), None, {
                    let size = p.bad(".size", vec![p.v("a")]);
                    p.k("+");
                    let unknown = p.bad("unknown", vec![]);
                    let call = p.call_bad(unknown, vec![p.field(p.v("b"), "item")]);
                    p.both_bad(size, call)
                }),
                p.var(p.k("var"), p.n("d"), None, p.v("b")),
                p.set(p.bad_step(p.place_("d"), "nothing"), "=", p.num("2")),
                p.set(p.bad_place("nope"), "=", p.num("3")),
            ],
            Some(p.match_(
                p.k("match"),
                p.subj(p.v("a")),
                vec![
                    p.arm(p.pat(p.bad_pat("??")), None, p.num("1")),
                    p.arm(p.pat(p.wild()), None, p.num("2")),
                ],
            )),
        )
    });
}

fn odd(p: &Pen) {
    for of in [Ty::INT, Ty::STR] {
        p.body_for("same", &[of], |p| p.b1(p.k("{"), p.v("x")));
    }
    p.body("front_of", |p| p.b1(p.k("{"), p.v("word")));
    // What is inside loses a refinement, with and without a check of the whole.
    for name in ["as_long", "shorter"] {
        p.body(name, |p| p.b1(p.k("{"), p.v("xs")));
    }
    p.body("shape", |p| {
        p.block(
            p.k("{"),
            vec![p.let_(
                p.k("let"),
                p.n("change"),
                None,
                p.if_(
                    p.k("if"),
                    p.v("loud"),
                    p.b1(p.k("{"), p.g("trim")),
                    Some(p.b1(p.k("{"), p.g("front_of"))),
                ),
            )],
            Some(p.call_value(p.v("change"), args![p.v("word")])),
        )
    });
    let things = p.rows("Thing");
    p.body_for("size_of", &[things], |p| {
        p.b1(p.k("{"), p.op(p.on(p.v("q")), p.n("count"), args![]))
    });
    p.body("twice", |p| {
        p.block(
            p.k("{"),
            vec![
                p.let_(
                    p.k("let"),
                    p.n("one"),
                    None,
                    same_of(p, Ty::INT, |p| p.num("1")),
                ),
                p.let_(
                    p.k("let"),
                    p.n("word"),
                    None,
                    same_of(p, Ty::STR, |p| p.s("\"a\"")),
                ),
                p.let_(p.k("let"), p.n("all"), None, p.g("Thing")),
                p.let_(
                    p.k("let"),
                    p.n("clean"),
                    None,
                    p.m(
                        p.list(p.k("["), vec![p.s("\" a \"")]),
                        p.n("map"),
                        args![p.g("trim")],
                    ),
                ),
            ],
            Some(p.bin(
                p.bin(p.f(p.n("size_of"), args![p.v("all")]), "==", p.v("one")),
                "&&",
                p.bin(
                    p.m(p.v("clean"), p.n("len"), args![]),
                    "==",
                    p.m(p.v("word"), p.n("len"), args![]),
                ),
            )),
        )
    });
    p.body("unwrap", |p| {
        p.block(
            p.k("{"),
            vec![p.let_pat(
                p.k("let"),
                p.of_record(p.k("{"), vec![p.fp(p.n("name"), p.bound("known"))]),
                p.v("y"),
            )],
            Some(p.match_(
                p.k("match"),
                p.subj(p.v("x")),
                vec![
                    p.arm(
                        p.pat(p.of_case(p.n(".some"), Some(vec![p.fb("value")]))),
                        None,
                        p.field(p.v("value"), "name"),
                    ),
                    p.arm(
                        p.pat(p.of_case(p.n(".none"), None)),
                        None,
                        p.if_(
                            p.k("if"),
                            p.bin(p.v("known"), "==", p.s("\"\"")),
                            p.b1(p.k("{"), p.null()),
                            Some(p.b1(p.k("{"), p.v("known"))),
                        ),
                    ),
                ],
            )),
        )
    });
}

/// `same(x)`, whose type is known from its body.
fn same_of(p: &Pen, of: Ty, x: impl Fn(&Pen) -> ExprId) -> ExprId {
    p.f_yields(p.n("same"), of, args![x(p)])
}
