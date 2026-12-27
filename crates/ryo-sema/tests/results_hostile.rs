//! Programs that nobody writes by hand: deep, wide, long, and with types that
//! have no end. Each ends soon, on a small stack.

#![forbid(unsafe_code)]

#[path = "results_support.rs"]
mod support;

use ryo_base::{Span, TextRange};
use ryo_sema::hir::{
    Arm, Block, Edit, ExprId, ExprKind, Handler, LinkTarget, Literal, LiteralKind, PatKind,
    PatLiteral, StmtKind, Template, TemplateKind, TemplatePart, Text,
};
use ryo_sema::ty::Ty;
use std::time::{Duration, Instant};
use support::{World, walked, world, world_despite};

/// How wide a program is.
const MANY: usize = 20_000;
/// How long a test may take, in a build without optimisation and beside
/// others.
const LIMIT: Duration = Duration::from_secs(50);

/// Runs it on a thread with a stack of 1 MiB.
fn small(test: fn()) {
    let start = Instant::now();
    let thread = std::thread::Builder::new().stack_size(1 << 20).spawn(test);
    let ended = thread.expect("a thread can be started").join();
    if let Err(why) = ended {
        std::panic::resume_unwind(why);
    }
    assert!(start.elapsed() < LIMIT, "{:?}", start.elapsed());
}

/// A place for the node `n`. No other has it.
fn at(edit: &Edit<'_>, n: usize) -> Span {
    let file = edit.body().span.file;
    Span::new(file, TextRange::at(n as u32, 1))
}

fn literal(edit: &mut Edit<'_>, ty: Ty, n: usize, kind: LiteralKind, text: &str) -> ExprId {
    let at = at(edit, n);
    edit.add(ty, at, ExprKind::Literal(written(kind, text)))
}

fn written(kind: LiteralKind, text: &str) -> Literal {
    Literal {
        kind,
        text: text.into(),
        value: None,
    }
}

fn int(edit: &mut Edit<'_>, n: usize) -> ExprId {
    literal(edit, Ty::INT, n, LiteralKind::Int, "1")
}

fn text(edit: &mut Edit<'_>, n: usize) -> ExprId {
    literal(edit, Ty::STR, n, LiteralKind::Str, "\"x\"")
}

/// Arms for the numbers from 0, and one for all others.
fn arms(edit: &mut Edit<'_>, subject: Ty, bodies: Vec<ExprId>) -> Vec<Arm> {
    let last = bodies.len() - 1;
    let arms = bodies.into_iter().enumerate();
    let arms = arms.map(|(n, body)| {
        let span = at(edit, n);
        let kind = if n == last || subject != Ty::INT {
            PatKind::Wildcard
        } else {
            PatKind::Literal(PatLiteral {
                negative: false,
                literal: written(LiteralKind::Int, &n.to_string()),
            })
        };
        Arm {
            pat: edit.add_pat(subject, span, kind),
            guard: None,
            body,
            span,
        }
    });
    arms.collect()
}

/// The conversions of a body.
fn count(world: &World, name: &str) -> usize {
    let body = world.body(name);
    let all = walked(body).into_iter();
    all.filter(|(_, expr)| matches!(expr.kind, ExprKind::ResultConversion(_)))
        .count()
}

fn links(world: &World, name: &str) -> usize {
    let body = world.body(name);
    let all = walked(body).into_iter();
    all.filter(|(_, expr)| matches!(expr.kind, ExprKind::Link { .. }))
        .count()
}

const ROUTES: &str = "\
    get \"/kelp\" { 1 }\n\
    get \"/deep/{trail...}\" (trail: str) { 1 }\n\
    get \"/reef/{weed}\" (weed: str) { 1 }\n";

/// The type that a function gives.
fn path(world: &World, name: &str) -> Ty {
    let body = world.body(name);
    body.result
}

#[test]
fn branchings_can_be_deep() {
    small(|| {
        const DEEP: usize = 250;
        let mut world = world("get \"/a\" { if true { 1 } else { \"x\" } }\n");
        let response = world.body("route").result;
        let error = {
            let types = &world.program.types;
            let library = ryo_sema::calls::library::library_def(&world.program, "Error");
            let def = library.expect("the library has it");
            let ids = world.program.types.clone().declared(def, &[]);
            assert!(!types.has_error(ids));
            ids
        };
        world.rewrite("route", |edit, _| {
            let mut inside = int(edit, 0);
            for n in 1..=DEEP {
                let other = text(edit, n);
                let span = at(edit, DEEP + n);
                let kind = match n % 4 {
                    0 => ExprKind::If {
                        cond: literal(edit, Ty::BOOL, n, LiteralKind::True, "true"),
                        then: inside,
                        otherwise: Some(other),
                    },
                    1 => {
                        let subject = int(edit, n);
                        let arms = arms(edit, Ty::INT, vec![other, inside]);
                        ExprKind::Match { subject, arms }
                    }
                    2 => {
                        let arms = arms(edit, error, vec![inside]);
                        let handler = Handler::Arms(arms);
                        ExprKind::Catch {
                            operand: other,
                            handler,
                        }
                    }
                    _ => {
                        let value = Some(inside);
                        let stmt = edit.add_stmt(span, StmtKind::Expr(other));
                        let stmts = vec![stmt];
                        ExprKind::Block(Block { stmts, value })
                    }
                };
                inside = edit.add(response, span, kind);
            }
            inside
        });
        assert_eq!(world.convert(), []);
        // Every one but the statement in each block.
        assert_eq!(count(&world, "route"), DEEP + 1 - (DEEP + 1) / 4);
    });
}

#[test]
fn a_match_can_be_wide() {
    small(|| {
        let mut world = world(&format!(
            "{ROUTES}fn there(n: int) -> Path {{ \"/kelp\" }}\n\
             get \"/a\" (data: bytes) {{ if true {{ data }} else {{ 1 }} }}\n"
        ));
        let response = world.body("route").result;
        let data = world.body("route").params[0];
        world.rewrite("route", |edit, _| {
            let each = (0..MANY).map(|n| match n % 3 {
                0 => int(edit, n),
                1 => text(edit, n),
                _ => {
                    let at = at(edit, n);
                    edit.add(Ty::BYTES, at, ExprKind::Local(data))
                }
            });
            let each = each.collect();
            let subject = int(edit, 0);
            let arms = arms(edit, Ty::INT, each);
            let span = at(edit, MANY);
            edit.add(response, span, ExprKind::Match { subject, arms })
        });
        let there = path(&world, "there");
        world.rewrite("there", |edit, _| {
            let each = (0..MANY).map(|n| match n % 2 {
                0 => literal(edit, there, n, LiteralKind::Str, "\"/kelp\""),
                _ => literal(edit, there, n, LiteralKind::Str, "\"/dulse\""),
            });
            let each = each.collect();
            let subject = int(edit, 0);
            let arms = arms(edit, Ty::INT, each);
            let span = at(edit, MANY);
            edit.add(there, span, ExprKind::Match { subject, arms })
        });
        assert_eq!(world.convert().len(), MANY / 3);
        assert_eq!(count(&world, "route"), MANY);
        assert_eq!(world.check(&[]).len(), MANY / 2);
        assert_eq!(links(&world, "there"), MANY / 2);
    });
}

#[test]
fn a_catch_and_a_block_can_be_wide() {
    small(|| {
        let mut world = world("get \"/a\" { if true { 1 } else { \"x\" } }\n");
        let response = world.body("route").result;
        let error = {
            let library = ryo_sema::calls::library::library_def(&world.program, "Error");
            world
                .program
                .types
                .declared(library.expect("the library has it"), &[])
        };
        world.rewrite("route", |edit, _| {
            let returns = (0..MANY).map(|n| {
                let value = (n % 2 == 0).then(|| int(edit, n));
                let span = at(edit, n);
                edit.add_stmt(span, StmtKind::Return(value))
            });
            let stmts = returns.collect();
            let each = (0..MANY).map(|n| text(edit, MANY + n)).collect();
            let arms = arms(edit, error, each);
            let operand = int(edit, 2 * MANY);
            let handler = Handler::Arms(arms);
            let span = at(edit, 2 * MANY + 1);
            let value = Some(edit.add(response, span, ExprKind::Catch { operand, handler }));
            edit.add(response, span, ExprKind::Block(Block { stmts, value }))
        });
        assert_eq!(world.convert(), []);
        assert_eq!(count(&world, "route"), 2 * MANY + 1);
    });
}

/// A `respond` in a `respond`, and so on.
#[test]
fn calls_can_be_deep() {
    small(|| {
        const DEEP: usize = 10_000;
        let mut world = world("get \"/a\" { respond(respond(1, 201), 201) }\n");
        world.rewrite("route", |edit, _| {
            let ExprKind::Block(Block {
                value: Some(outer), ..
            }) = edit.body().expr(edit.body().root).kind
            else {
                panic!("a route has a block");
            };
            let ExprKind::Call(call) = edit.body().expr(outer).kind.clone() else {
                panic!("it is a call");
            };
            let response = edit.body().expr(outer).ty;
            let mut inside = outer;
            for n in 0..DEEP {
                let mut call = call.clone();
                call.args[0].value = ryo_sema::hir::ArgValue::Expr(inside);
                call.args[1].value = ryo_sema::hir::ArgValue::Expr(int(edit, n));
                let span = at(edit, DEEP + n);
                inside = edit.add(response, span, ExprKind::Call(call));
            }
            inside
        });
        assert_eq!(world.convert(), []);
        // What the route gives, and what each `respond` is given.
        assert_eq!(count(&world, "route"), DEEP + 3);
    });
}

#[test]
fn a_list_and_a_map_of_links_can_be_long() {
    small(|| {
        // So many that a step for each pair of them would not end in time.
        const LONG: usize = 5 * MANY;
        let mut world = world(&format!(
            "{ROUTES}fn all() -> [Path] {{ [\"/kelp\"] }}\n\
             fn named() -> map<str, Path> {{ [\"x\": \"/kelp\"] }}\n\
             fn one() -> Path {{ \"/kelp\" }}\n"
        ));
        let there = path(&world, "one");
        let list = path(&world, "all");
        world.rewrite("all", |edit, _| {
            let each = (0..LONG).map(|n| {
                literal(
                    edit,
                    there,
                    n,
                    LiteralKind::Str,
                    &format!("\"/reef/{n}?a={n}\""),
                )
            });
            let each = each.collect();
            let span = at(edit, LONG);
            edit.add(list, span, ExprKind::List(each))
        });
        let map = path(&world, "named");
        world.rewrite("named", |edit, _| {
            let each = (0..LONG).map(|n| {
                let key = literal(edit, Ty::STR, n, LiteralKind::Str, &format!("\"{n}\""));
                let to = format!("\"/deep/{n}/x\"");
                (key, literal(edit, there, LONG + n, LiteralKind::Str, &to))
            });
            let each = each.collect();
            let span = at(edit, LONG);
            edit.add(map, span, ExprKind::Map(each))
        });
        assert_eq!(world.check(&[]), []);
        assert_eq!(links(&world, "all"), LONG);
        assert_eq!(links(&world, "named"), LONG);
    });
}

/// Links at every place of a parent that is changed as a whole, and in parents
/// inside of such parents. No text says all of this: a `Path` is no key.
#[test]
fn a_link_can_stand_at_every_place() {
    let mut world = world(&format!(
        "{ROUTES}fn there() -> Path {{ \"/kelp\" }}\n\
         fn fails() -> Path {{ throw NotFound(\"x\") }}\n"
    ));
    let there = path(&world, "there");
    let library = ryo_sema::calls::library::library_def(&world.program, "Error");
    let mut all = 0;
    world.rewrite("there", |edit, types| {
        let error = types.declared(library.expect("the library has it"), &[]);
        let list = types.list(there);
        let lists = types.list(list);
        let map = types.map(there, lists);
        let mut link = |edit: &mut Edit<'_>| {
            all += 1;
            literal(edit, there, all, LiteralKind::Str, "\"/kelp\"")
        };
        let mut next = 1_000;
        let mut put = |edit: &mut Edit<'_>, ty: Ty, kind: ExprKind| {
            next += 1;
            let span = at(edit, next);
            edit.add(ty, span, kind)
        };
        let mut entries = Vec::new();
        for _ in 0..2 {
            let mut inner = Vec::new();
            for count in [2, 0, 1] {
                let each = (0..count).map(|_| link(edit)).collect();
                inner.push(put(edit, list, ExprKind::List(each)));
            }
            let value = put(edit, lists, ExprKind::List(inner));
            entries.push((link(edit), value));
        }
        let map_value = put(edit, map, ExprKind::Map(entries));
        let pat = edit.add_pat(map, at(edit, 2_000), PatKind::Wildcard);
        let first = edit.add_stmt(
            at(edit, 2_001),
            StmtKind::Let {
                pat,
                ty: None,
                value: map_value,
            },
        );
        // `catch` around a `match`, whose subject is a link as well.
        let bodies = vec![link(edit), link(edit)];
        let subject = link(edit);
        let own = arms(edit, there, bodies);
        let operand = put(edit, there, ExprKind::Match { subject, arms: own });
        let bodies = vec![link(edit), link(edit)];
        let handler = Handler::Arms(arms(edit, error, bodies));
        let caught = put(edit, there, ExprKind::Catch { operand, handler });
        let bodies = vec![link(edit)];
        let handler = Handler::Arms(arms(edit, error, bodies));
        let operand = link(edit);
        let outer = put(edit, there, ExprKind::Catch { operand, handler });
        let pat = edit.add_pat(there, at(edit, 2_002), PatKind::Wildcard);
        let second = edit.add_stmt(
            at(edit, 2_003),
            StmtKind::Let {
                pat,
                ty: None,
                value: outer,
            },
        );
        // A hole that is a link, in one that is another.
        let mut hole = link(edit);
        for n in 0..3 {
            all += 1;
            let parts = vec![
                TemplatePart::Text(Text {
                    text: "/reef/".into(),
                    value: None,
                    span: at(edit, 3_000 + n),
                }),
                TemplatePart::Hole(hole),
            ];
            let kind = TemplateKind::Str;
            hole = put(edit, there, ExprKind::Template(Template { kind, parts }));
        }
        let pat = edit.add_pat(there, at(edit, 2_004), PatKind::Wildcard);
        let third = edit.add_stmt(
            at(edit, 2_005),
            StmtKind::Let {
                pat,
                ty: None,
                value: hole,
            },
        );
        let block = Block {
            stmts: vec![first, second, third],
            value: Some(caught),
        };
        put(edit, there, ExprKind::Block(block))
    });
    assert_eq!(world.check(&[]), []);
    assert_eq!(links(&world, "there"), all);
    // Each literal is inside of one, and there is no other.
    for (_, expr) in walked(world.body("there")) {
        if let ExprKind::Link { literal, .. } = expr.kind {
            let kind = &world.body("there").expr(literal).kind;
            assert!(matches!(kind, ExprKind::Literal(_) | ExprKind::Template(_)));
            all -= 1;
        }
    }
    assert_eq!(all, 0);
}

#[test]
fn a_link_can_be_long() {
    small(|| {
        let mut world = world(&format!(
            "{ROUTES}fn there() -> Path {{ \"/kelp\" }}\n\
             fn holes(a: str) -> Path {{ \"/deep/{{a}}\" }}\n\
             fn nowhere() -> Path {{ \"/kelp\" }}\n\
             fn slashes() -> Path {{ \"/kelp\" }}\n"
        ));
        let there = path(&world, "there");
        let long = "/x".repeat(MANY);
        let texts = [
            ("there", format!("\"/deep{long}\"")),
            ("nowhere", format!("\"/shore{long}\"")),
            ("slashes", format!("\"/deep{long}{}\"", "/".repeat(MANY))),
        ];
        for (n, (name, text)) in texts.iter().enumerate() {
            world.rewrite(name, |edit, _| {
                literal(edit, there, n, LiteralKind::Str, text)
            });
        }
        let local = world.body("holes").params[0];
        world.rewrite("holes", |edit, _| {
            let mut parts = vec![TemplatePart::Text(Text {
                text: "/deep/".into(),
                value: None,
                span: at(edit, 0),
            })];
            for n in 0..MANY {
                let span = at(edit, n + 1);
                parts.push(TemplatePart::Hole(edit.add(
                    Ty::STR,
                    span,
                    ExprKind::Local(local),
                )));
                parts.push(TemplatePart::Text(Text {
                    text: "/x/".into(),
                    value: None,
                    span,
                }));
            }
            let span = at(edit, MANY + 2);
            parts.push(TemplatePart::Hole(edit.add(
                Ty::STR,
                span,
                ExprKind::Local(local),
            )));
            let kind = TemplateKind::Str;
            edit.add(there, span, ExprKind::Template(Template { kind, parts }))
        });
        let reports = world.check(&[]);
        assert_eq!(reports.len(), 2);
        assert!(
            reports
                .iter()
                .all(|one| one.hints().iter().all(|hint| hint.len() < 1200))
        );
        for (name, count) in [("there", 1), ("holes", 1), ("nowhere", 0), ("slashes", 0)] {
            assert_eq!(links(&world, name), count, "{name}");
        }
        let body = world.body("holes");
        let own = walked(body)
            .into_iter()
            .find_map(|(_, expr)| match &expr.kind {
                ExprKind::Link { target, .. } => Some(target.clone()),
                _ => None,
            });
        let Some(LinkTarget::Route(def)) = own else {
            panic!("it leads to a route");
        };
        assert_eq!(world.route(def), "get /deep/{trail...}");
    });
}

/// With many routes, and each a report of its own.
#[test]
fn many_links_can_lead_nowhere() {
    small(|| {
        use std::fmt::Write as _;
        let mut text = String::new();
        for n in 0..1_000 {
            writeln!(text, "get \"/a{n}/{{x}}/b\" (x: int) {{ 1 }}").expect("it has room");
        }
        text.push_str("fn all() -> [Path] { [\"/a1/x/b\"] }\n");
        let mut world = world(&text);
        let list = path(&world, "all");
        let ryo_sema::ty::TyKind::List(there) = world.program.types.kind(list) else {
            panic!("it is a list");
        };
        world.rewrite("all", |edit, _| {
            let each = (0..MANY)
                .map(|n| literal(edit, there, n, LiteralKind::Str, &format!("\"/a{n}/x\"")));
            let each = each.collect();
            let span = at(edit, MANY);
            edit.add(list, span, ExprKind::List(each))
        });
        let reports = world.check(&[]);
        assert_eq!(reports.len(), MANY);
        assert_eq!(links(&world, "all"), 0);
        assert_eq!(
            reports.iter().filter(|one| !one.hints().is_empty()).count(),
            100
        );
        assert_eq!(world.check_with(false, &|_| false), []);
    });
}

/// An alias that stands for itself was refused before, and as the key of a map
/// it is followed no further.
#[test]
fn an_alias_can_stand_for_itself() {
    small(|| {
        for (names, count) in [
            ("type One = One\n", 1),
            ("type One = Two\ntype Two = One\n", 1),
            ("type One = Two(1..3)\ntype Two = One\n", 1),
            ("type One<T> = Two<T>\ntype Two<T> = One<[T]>\n", 1),
        ] {
            let one = if names.contains('<') {
                "One<int>"
            } else {
                "One"
            };
            let mut own = world_despite(
                &format!(
                    "{names}type Holds {{ at: map<{one}, int> }}\n\
                     fn a(v: map<{one}, int>) -> Response {{ respond(v) }}\n\
                     fn b(v: Holds) -> Response {{ respond(v) }}\n"
                ),
                &vec![""; count],
            );
            assert_eq!(own.convert(), [], "{names}");
        }
    });
}

/// Types without an end, as the result of a route and as what `respond` is
/// given.
#[test]
fn a_type_can_hold_itself_and_grow() {
    small(|| {
        let endless = "R-5.9-5";
        let mut own = world_despite(
            "table Shelf { room: str }\n\
             type Tree { name: str, inner: [Tree] }\n\
             type Grow<T> { it: T, next: Grow<[T]>? }\n\
             type Both<T, U> { it: T, next: Both<Box<U>, [T]>? }\n\
             type Box<T> { it: T }\n\
             type Hidden { pin: secret, next: [Hidden] }\n\
             fn a(v: Tree) -> Response { respond(v) }\n\
             fn b(v: Grow<int>) -> Response { respond(v) }\n\
             fn c(v: Grow<html>) -> Response { respond(v) }\n\
             fn d(v: Both<int, html>) -> Response { respond(v) }\n\
             fn e(v: Grow<secret>) -> Response { respond(^v) }\n\
             fn f(v: Both<int, Shelf>) -> Response { created(^v) }\n\
             fn g(v: Hidden) -> Response { respond(^v) }\n\
             fn h(v: Grow<Form<Tree>>) -> Response { respond(^v) }\n\
             fn i(v: Both<int, Form<Tree>>) -> Response { respond(^v) }\n\
             fn j(v: stream<Grow<stream<int>>>) -> Response { respond(^v) }\n",
            &[endless, endless],
        );
        let types = &own.program.types;
        let is = |&id: &_| types.decl_kind(id).is_some() && types.grows(id);
        let grows = own.program.defs().ids().filter(is).count();
        assert!(grows >= 2, "{grows}");
        let reports = own.convert();
        let rules = [
            "R-6.1-3", "R-6.1-3", "R-6.1-3", "R-13.1-2", "R-13.1-2", "R-13.1-2",
        ];
        own.expect(&reports, &rules.map(|rule| (rule, "v")));
        let rows = [
            ("a", "Data `v`"),
            ("b", "Data `v`"),
            ("c", "Data waits `v`"),
            ("d", "Data waits `v`"),
            ("e", "Data `v`"),
            ("j", "Stream `v`"),
        ];
        for (name, row) in rows {
            assert_eq!(own.conversions(own.body(name)), [row], "{name}");
        }
        let mut route = world_despite(
            "type Grow<T> { it: T, next: Grow<[T]>? }\n\
             get \"/a\" (v: Grow<Grow<html>>) { v }\n",
            &[endless],
        );
        assert_eq!(route.convert(), []);
        assert_eq!(route.conversions(route.body("route")), ["Data waits `v`"]);
    });
}
