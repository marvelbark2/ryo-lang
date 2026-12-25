//! What it costs to find the acts, the order and the gaps, and to ask each
//! node whether it waits: about twice as much for a program twice as large.

use super::harbour::{Back, col};
use super::later::{in_batches, read_in, titles_of};
use super::policies::Guarded;
use super::situations::deferred;
use super::world::{Draw, Made, World};
use crate::calls::order::each_use;
use crate::calls::{Gaps, Order, Unit};
use crate::effects::can_wait;
use crate::hir::{
    BodyKind, BodyOwner, ExprId, ExprKind, ItRole, LocalId, LocalOrigin, LogicOp, PatKind,
    ProjectEntry, SiteKind, StmtId, Verb,
};
use crate::ty::{DeclKind, Field, LibraryPart, Presence, Ty};
use std::sync::{Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// Everything that is asked of the acts of a program.
fn ask(made: &Made) -> usize {
    let calls = made.calls();
    let order = Order::of(&calls);
    let gaps = Gaps::of(&calls, &order);
    let mut found = 0;
    for &unit in order.groups().flatten() {
        found += usize::from(gaps.contains(unit));
        each_use(&calls, unit, &mut |_| found += 1);
        if let Unit::Body(body) | Unit::Lambda(body, _) = unit {
            let nodes = calls.unit_nodes(unit);
            let waits = nodes
                .iter()
                .filter(|&&node| calls.waits(body, node, &|_| false));
            found += waits.count();
            let waits = nodes.iter().filter(|&&node| can_wait(&calls, body, node));
            found += waits.count();
        }
    }
    found
}

/// Asks a program of the size and one of an eighth of it. For each of the three
/// doublings between them it may cost 2.6 times as much, and no more. What costs
/// as much as the program is long comes to 8, and what grows with its square to
/// 64, so that neither other work on the machine nor a cache that is too small
/// decides.
///
/// Of each the shortest time counts, since other work makes a time longer and
/// never shorter. The work has a thread of its own, so that one which grows
/// much faster fails soon, and not when it is done.
fn grows_with_the_program(size: usize, program: fn(usize) -> Made) {
    // One at a time: they would measure each other.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let (done, is_done) = mpsc::channel();
    thread::spawn(move || done.send(growth(size, program)));
    let growth = is_done.recv_timeout(Duration::from_secs(40));
    let growth = growth.expect("it is done in time");
    assert!(growth <= MOST, "{size}: {growth:.1} times as much");
}

/// How much more the whole costs than an eighth of it. While it is too much, it
/// is asked again for some seconds.
fn growth(size: usize, program: fn(usize) -> Made) -> f64 {
    let programs = [program(size / 8), program(size)];
    let mut best = [Duration::MAX; 2];
    let start = Instant::now();
    loop {
        for (made, best) in programs.iter().zip(&mut best) {
            for _ in 0..3 {
                let start = Instant::now();
                std::hint::black_box(ask(made));
                *best = start.elapsed().min(*best);
            }
        }
        let growth = best[1].as_secs_f64() / best[0].as_secs_f64();
        if growth <= MOST || start.elapsed() > Duration::from_secs(20) {
            return growth;
        }
    }
}

/// 2.6 times for each doubling.
const MOST: f64 = 2.6 * 2.6 * 2.6;

/// `run { run { … } }`.
fn chain_of_lambdas(size: usize) -> Made {
    let mut w = World::new();
    let runner = w.runner("trace", "trace");
    w.function("f", &[], Ty::INT, |d| {
        let mut inner = d.int();
        let thunk = d.w.thunk(Ty::INT);
        for _ in 0..size {
            let lambda = d.b.lambda(Vec::new(), inner, Ty::INT, d.w.span);
            let lambda = d.expr(thunk, ExprKind::Lambda(lambda));
            inner = d.run(runner, lambda);
        }
        inner
    });
    w.finish_unchecked()
}

/// `run { … }; run { … }`.
fn lambdas_side_by_side(size: usize) -> Made {
    let mut w = World::new();
    let runner = w.runner("trace", "trace");
    w.function("f", &[], Ty::VOID, |d| {
        let all = (0..size)
            .map(|_| {
                let block = d.lambda(&[], |d, _| d.int());
                d.run(runner, block)
            })
            .collect();
        d.all(all)
    });
    w.finish_unchecked()
}

/// Tables that belong to each other two by two, and a function for each that
/// deletes a row of it.
fn tables_with_a_delete(size: usize) -> Made {
    let mut w = World::for_definitions(3 * size + 10);
    let mut tables = Vec::new();
    for n in 0..size {
        let owner = (n % 2 == 1).then(|| w.row(tables[n - 1]));
        let mut columns = vec![("title", Ty::STR)];
        columns.extend(owner.map(|row| ("owner", row)));
        tables.push(w.table(&format!("T{n}"), &columns));
    }
    for (n, table) in tables.into_iter().enumerate() {
        w.function(&format!("f{n}"), &[], Ty::INT, |d| {
            let query = d.query(table);
            d.of_value(query, "delete", Vec::new(), Ty::INT)
        });
    }
    w.finish_unchecked()
}

/// Record types of which each holds the next and the last holds the first, and
/// a function for each that logs a value of it.
fn types_that_hold_each_other(size: usize) -> Made {
    let mut w = World::for_definitions(3 * size + 10);
    let part = LibraryPart::Module(w.p.name("std.log"));
    let log = w.entry(part, "info", &["T"], |_, own| (vec![own[0]], Ty::VOID));
    w.info(log).waits = true;
    let defs: Vec<_> = (0..size)
        .map(|n| w.declare(DeclKind::Record, &format!("R{n}"), &[]))
        .collect();
    let types: Vec<Ty> = defs
        .iter()
        .map(|&def| w.types().declared(def, &[]))
        .collect();
    let next = w.p.name("next");
    for (n, &def) in defs.iter().enumerate() {
        let held = w.types().nullable(types[(n + 1) % size]);
        w.fill(def, &[Field::required(next, held)]);
    }
    for (n, ty) in types.into_iter().enumerate() {
        w.function(&format!("f{n}"), &[("x", ty)], Ty::VOID, |d| {
            let value = d.param(0);
            d.library(log, vec![ty], vec![value], Ty::VOID)
        });
    }
    w.finish_unchecked()
}

/// Record types of which each holds the next, a key of a table of its own and a
/// default, and for each a function that decodes a value of it and a route that
/// has one for its body.
fn types_that_are_decoded(size: usize) -> Made {
    let mut w = World::for_definitions(5 * size + 10);
    let json = w.prelude("json");
    let decode = w.entry(json, "decode", &["T"], |_, own| (vec![Ty::JSON], own[0]));
    let [own, next, n] = ["own", "next", "n"].map(|name| w.p.name(name));
    let mut held: Option<Ty> = None;
    for k in 0..size {
        let (table, policy) = w.table_with(&format!("T{k}"), &[("title", Ty::STR)], true);
        w.policy(table, policy.expect("it has one"), |d, it| {
            let (title, text) = (d.field(it, "title", Ty::STR), d.text());
            d.equal(title, text)
        });
        let row = w.row(table);
        let def = w.declare(DeclKind::Record, &format!("R{k}"), &[]);
        let kind = SiteKind::FieldDefault {
            case: None,
            field: n,
        };
        let site = w.p.site(def, kind, w.span);
        let used = w.types().site_use(site, &[]);
        let mut fields = vec![
            Field::required(own, w.types().id(row)),
            Field::new(n, Ty::INT, Presence::Default(used)),
        ];
        let below = held.map(|held| w.types().nullable(held));
        fields.extend(below.map(|below| Field::required(next, below)));
        w.fill(def, &fields);
        w.body(
            BodyOwner::Site(site),
            BodyKind::Default,
            &[],
            Ty::INT,
            |d| d.int(),
        );
        let ty = w.types().declared(def, &[]);
        w.function(&format!("f{k}"), &[("j", Ty::JSON)], ty, |d| {
            let json = d.param(0);
            d.library(decode, vec![ty], vec![json], ty)
        });
        let route = w.define_without_name_here();
        w.route_header(route, Verb::Post, &[("body", ty, None)], Vec::new(), None);
        w.route_body(route, &[("body", ty)]);
        held = Some(ty);
    }
    w.finish_unchecked()
}

/// `r.{ n }.{ n }…`: each is a projection of the one before.
fn projections_of_each_other(size: usize) -> Made {
    let mut w = World::new();
    let row = w.record("Row", &[("n", Ty::INT)]);
    let n = Field::required(w.p.name("n"), Ty::INT);
    let made = w.types().record(&[n]);
    w.function("f", &[("row", row)], made, |d| {
        let mut subject = d.param(0);
        for _ in 0..size {
            let of = d.ty(subject);
            let (it, name) = (d.w.p.name("it"), d.w.name("n"));
            let origin = LocalOrigin::It(ItRole::Subject);
            let it = d.b.local(it, of, d.w.span, origin);
            let own = d.local(it);
            let value = d.field(own, "n", Ty::INT);
            let entries = vec![ProjectEntry::Field { name, value }];
            let kind = ExprKind::Project {
                subject,
                it,
                entries,
            };
            subject = d.expr(made, kind);
        }
        subject
    });
    w.finish_unchecked()
}

/// `<Deferred of={Part} p0=… p1=… />`, which gives a component every second of
/// its parameters and leaves the others to their defaults.
fn a_deferred_part_with_parameters(size: usize) -> Made {
    let mut w = World::new();
    let names: Vec<String> = (0..size).map(|n| format!("p{n}")).collect();
    let params: Vec<_> = names.iter().map(|name| (&**name, Ty::INT)).collect();
    let (part, sites) = w.with_defaults("Part", &params, size, Ty::HTML, |d| d.markup());
    for site in sites {
        w.default(site, Ty::INT, |d| d.int());
    }
    w.function("Page", &[], Ty::HTML, |d| {
        let given: Vec<_> = names.iter().step_by(2).collect();
        let given: Vec<_> = given.into_iter().map(|name| (&**name, d.int())).collect();
        deferred(d, part, &given)
    });
    w.finish_unchecked()
}

/// Queries of which each is made of the one before and has a name, a stream of
/// the last for every one of them, and as many names for one of these streams,
/// which is read after the commit.
fn streams_that_are_read_later(size: usize) -> Made {
    let mut g = Guarded::new();
    let issue = g.issue;
    g.w.function("f", &[], Ty::VOID, |d| {
        let mut stmts = Vec::new();
        let mut query = titles_of(d, issue);
        let ty = d.ty(query);
        for _ in 0..size {
            let (bound, name) = d.bind("q", query);
            stmts.push(bound);
            let (name, one) = (d.local(name), d.int());
            query = d.of_value(name, "limit", vec![one], ty);
        }
        let (bound, last) = d.bind("q", query);
        stmts.push(bound);
        for _ in 0..size {
            let last = d.local(last);
            let all = in_batches(d, last);
            stmts.push(d.stmt(all));
        }
        let last = d.local(last);
        let mut all = in_batches(d, last);
        for _ in 0..size {
            let (bound, name) = d.bind("s", all);
            stmts.push(bound);
            all = d.local(name);
        }
        stmts.extend(read_in(d, all, "after_commit"));
        d.block(stmts, None)
    });
    g.w.finish_unchecked()
}

/// A query, what `draw` makes of it, and a stream of that which is read after
/// the commit.
fn read_later(draw: impl FnOnce(&mut Draw<'_>, &mut Vec<StmtId>, ExprId) -> ExprId) -> Made {
    let mut g = Guarded::new();
    let issue = g.issue;
    g.w.function("f", &[], Ty::VOID, |d| {
        let mut stmts = Vec::new();
        let all = titles_of(d, issue);
        let all = draw(d, &mut stmts, all);
        let all = in_batches(d, all);
        stmts.extend(read_in(d, all, "after_commit"));
        d.block(stmts, None)
    });
    g.w.finish_unchecked()
}

/// `var q = …; q = q.limit(1); q = q.limit(1); …`.
fn a_query_that_is_changed(size: usize) -> Made {
    read_later(|d, stmts, all| {
        let ty = d.ty(all);
        let (bound, q) = d.variable("q", all);
        stmts.push(bound);
        for _ in 0..size {
            let (one, own) = (d.int(), d.local(q));
            let next = d.of_value(own, "limit", vec![one], ty);
            let place = d.place(q, Vec::new());
            stmts.push(d.assign(place, next));
        }
        d.local(q)
    })
}

/// `let { q } = { q: … }; let { q } = { q }; …`.
fn a_query_in_patterns(size: usize) -> Made {
    read_later(|d, stmts, mut all| {
        let ty = d.ty(all);
        for _ in 0..size {
            let record = d.record(&[("q", all)]);
            let (q, pat) = d.named("q", ty, LocalOrigin::Let);
            let fields = d.field_pat("q", pat);
            let pat = d.pat(d.ty(record), PatKind::Record(fields));
            stmts.push(d.let_be(pat, record));
            all = d.local(q);
        }
        all
    })
}

/// `{ a: …, b: … }`, of which every field is read.
fn a_record_of_queries(size: usize) -> Made {
    read_later(|d, stmts, all| {
        let ty = d.ty(all);
        let (bound, q) = d.bind("q", all);
        stmts.push(bound);
        let names: Vec<_> = (0..size).map(|n| format!("q{n}")).collect();
        let fields: Vec<_> = names.iter().map(|name| (&**name, d.local(q))).collect();
        let record = d.record(&fields);
        let (bound, r) = d.bind("r", record);
        stmts.push(bound);
        let read = names.iter().map(|name| {
            let own = d.local(r);
            d.field(own, name, ty)
        });
        let read = read.collect();
        let list = d.list(read);
        d.first(list)
    })
}

/// `let f = q => q; let q = f(q); …`, or with one `var f` for all of them, of
/// which nobody knows where it is what.
fn a_query_in_lambdas(size: usize, is_one: bool) -> Made {
    read_later(|d, stmts, mut all| {
        let ty = d.ty(all);
        let same = |d: &mut Draw<'_>| d.lambda(&[("q", ty)], |d, own| d.local(own[0]));
        let first = same(d);
        let (bound, one) = d.variable("f", first);
        stmts.push(bound);
        for _ in 0..size {
            let next = same(d);
            let f = if is_one {
                let place = d.place(one, Vec::new());
                stmts.push(d.assign(place, next));
                one
            } else {
                let (bound, f) = d.bind("f", next);
                stmts.push(bound);
                f
            };
            let f = d.local(f);
            let value = d.call_value(f, vec![all]);
            let (bound, q) = d.bind("q", value);
            stmts.push(bound);
            all = d.local(q);
        }
        all
    })
}

/// `let f = (q0, q1, …) => q0; [f, f, …]; f(…)`, with as many parameters as uses,
/// or `run(f); run(f); …`.
fn a_lambda_with_parameters(size: usize, is_given: bool) -> Made {
    read_later(|d, stmts, all| {
        let ty = d.ty(all);
        let names: Vec<_> = (0..size).map(|n| format!("q{n}")).collect();
        let params: Vec<_> = names.iter().map(|name| (&**name, ty)).collect();
        let f = d.lambda(&params, |d, own| d.local(own[0]));
        let of = d.ty(f);
        let (bound, f) = d.bind("f", f);
        stmts.push(bound);
        let part = d.w.prelude("coll");
        let run = d.w.entry(part, "run", &[], |_, _| (vec![of], Ty::VOID));
        if is_given {
            for _ in 0..size {
                let own = d.local(f);
                let run = d.library(run, Vec::new(), vec![own], Ty::VOID);
                stmts.push(d.stmt(run));
            }
        } else {
            let all = (0..size).map(|_| d.local(f)).collect();
            let all = d.list(all);
            stmts.push(d.stmt(all));
        }
        let (bound, q) = d.bind("q", all);
        stmts.push(bound);
        let f = d.local(f);
        let all = (0..size).map(|_| d.local(q)).collect();
        d.call_value(f, all)
    })
}

/// `both(q => …, many); …`, of a function with as many parameters as there are
/// calls. None of them can be a function.
fn a_function_of_many_that_is_given(size: usize) -> Made {
    read_later(|d, stmts, all| {
        let ty = d.ty(all);
        let names: Vec<_> = (0..size).map(|n| format!("n{n}")).collect();
        let params: Vec<_> = names.iter().map(|name| (&**name, Ty::INT)).collect();
        let many = d.w.function("many", &params, Ty::INT, |d| d.int());
        let reads = d.w.types().function(&[ty], Ty::INT);
        let of = d.w.types().function(&vec![Ty::INT; size], Ty::INT);
        let part = d.w.prelude("coll");
        let both =
            d.w.entry(part, "both", &[], |_, _| (vec![reads, of], Ty::INT));
        for _ in 0..size {
            let read = d.lambda(&[("q", ty)], |d, own| {
                let q = d.local(own[0]);
                let all = in_batches(d, q);
                let stmts = read_in(d, all, "after_commit");
                let one = d.int();
                d.block(stmts, Some(one))
            });
            let many = d.function(many);
            let both = d.library(both, Vec::new(), vec![read, many], Ty::INT);
            stmts.push(d.stmt(both));
        }
        all
    })
}

/// `s.notes.where(n => n.shelf.notes.where(…).exists()).exists()`, in which
/// every condition is about a row of its own and that of the first.
fn conditions_in_conditions(size: usize) -> Made {
    fn some(d: &mut Draw<'_>, shelf: ExprId, first: LocalId, note: Ty, left: usize) -> ExprId {
        let (row, notes) = (d.ty(shelf), d.w.types().query(note));
        // The innermost comes first, and each has its own row from the start.
        let rows: Vec<_> = (0..left)
            .map(|_| {
                let (name, span) = (d.w.p.name("n"), d.w.span);
                d.b.local(name, note, span, LocalOrigin::Lambda(0))
            })
            .collect();
        let mut inner = d.yes();
        for (n, &own) in rows.iter().enumerate().rev() {
            let shelf = match n.checked_sub(1) {
                None => shelf,
                Some(outer) => {
                    let outer = d.local(rows[outer]);
                    d.relation(outer, "shelf", row)
                }
            };
            let all = d.relation(shelf, "notes", notes);
            let first = d.local(first);
            let title = d.field(first, "title", Ty::STR);
            let own_title = d.local(own);
            let own_title = d.field(own_title, "title", Ty::STR);
            let is_it = d.equal(title, own_title);
            let is_it = d.logic(LogicOp::And, is_it, inner);
            let span = d.w.span;
            let lambda = d.b.lambda(vec![own], is_it, Ty::BOOL, span);
            let of = d.w.types().function(&[note], Ty::BOOL);
            let lambda = d.expr(of, ExprKind::Lambda(lambda));
            let some = d.of_value(all, "where", vec![lambda], notes);
            inner = d.of_value(some, "exists", Vec::new(), Ty::BOOL);
        }
        inner
    }
    let mut g = Guarded::new();
    let [shelf] = g.w.tables(["Shelf"]);
    let on = g.w.row(shelf);
    let note = g.w.table("Note", &[("title", Ty::STR), ("shelf", on)]);
    let notes = [("notes", note, Back::By("shelf"))];
    g.w.has(shelf, &[col("title", Ty::STR)], &notes, &[]);
    let note = g.w.row(note);
    g.w.function("f", &[], Ty::VOID, |d| {
        let all = d.w.types().query(on);
        let is_it = d.lambda(&[("s", on)], |d, row| {
            let own = d.local(row[0]);
            some(d, own, row[0], note, size)
        });
        let all = d.of_table(shelf, "where", vec![is_it], all);
        let all = in_batches(d, all);
        let stmts = read_in(d, all, "after_commit");
        d.block(stmts, None)
    });
    g.w.finish_unchecked()
}

/// Functions of which each calls the next, and the last the first if they are
/// a ring.
fn functions(size: usize, is_ring: bool) -> Made {
    let mut w = World::for_definitions(size + 10);
    let defs: Vec<_> = (0..size).map(|n| w.define(&format!("f{n}"))).collect();
    for &def in &defs {
        w.signature(def, &[], &[], Ty::INT);
    }
    for (n, &def) in defs.iter().enumerate() {
        let next = match defs.get(n + 1) {
            None if is_ring => Some(defs[0]),
            next => next.copied(),
        };
        w.body(
            BodyOwner::Def(def),
            BodyKind::Function,
            &[],
            Ty::INT,
            |d| match next {
                Some(next) => d.call(next, Vec::new()),
                None => d.int(),
            },
        );
    }
    w.finish_unchecked()
}

/// `row.owner == (row.owner == …)`: relations at every depth of an expression
/// that no statement is around.
fn relations_in_each_other(size: usize) -> Made {
    let mut w = World::new();
    let owner = w.table("Owner", &[("title", Ty::STR)]);
    let row = w.row(owner);
    let note = w.table("Note", &[("owner", row)]);
    let note = w.row(note);
    let relation = |d: &mut Draw<'_>| -> ExprId {
        let subject = d.param(0);
        let name = d.w.p.name("owner");
        d.expr(row, ExprKind::Relation { subject, name })
    };
    w.function("f", &[("note", note)], Ty::BOOL, |d| {
        let mut inner = relation(d);
        for _ in 0..size {
            let left = relation(d);
            inner = d.equal(left, inner);
        }
        inner
    });
    w.finish_unchecked()
}

#[test]
fn lambdas_in_each_other_cost_what_they_are() {
    grows_with_the_program(50_000, chain_of_lambdas);
}

#[test]
fn lambdas_side_by_side_cost_what_they_are() {
    grows_with_the_program(50_000, lambdas_side_by_side);
}

#[test]
fn deletions_cost_what_they_reach() {
    grows_with_the_program(5_000, tables_with_a_delete);
}

#[test]
fn types_are_looked_at_once() {
    grows_with_the_program(10_000, types_that_hold_each_other);
}

#[test]
fn to_decode_a_type_costs_what_is_in_it() {
    grows_with_the_program(4_000, types_that_are_decoded);
}

#[test]
fn projections_cost_what_they_are() {
    grows_with_the_program(20_000, projections_of_each_other);
}

#[test]
fn a_deferred_part_costs_what_is_in_its_tag() {
    grows_with_the_program(8_000, a_deferred_part_with_parameters);
}

#[test]
fn streams_that_are_read_later_cost_what_they_are() {
    grows_with_the_program(8_000, streams_that_are_read_later);
}

#[test]
fn a_query_that_is_changed_costs_what_is_done_to_it() {
    grows_with_the_program(8_000, a_query_that_is_changed);
}

#[test]
fn a_query_in_patterns_costs_what_they_are() {
    grows_with_the_program(8_000, a_query_in_patterns);
}

#[test]
fn a_record_of_queries_costs_what_it_has() {
    grows_with_the_program(8_000, a_record_of_queries);
}

#[test]
fn a_query_in_lambdas_costs_what_they_are() {
    grows_with_the_program(8_000, |size| a_query_in_lambdas(size, false));
}

#[test]
fn a_query_in_lambdas_with_one_name_costs_what_they_are() {
    grows_with_the_program(8_000, |size| a_query_in_lambdas(size, true));
}

#[test]
fn a_lambda_with_parameters_costs_what_it_is() {
    grows_with_the_program(1_000, |size| a_lambda_with_parameters(size, false));
}

#[test]
fn a_lambda_with_parameters_that_is_given_costs_what_it_is() {
    grows_with_the_program(1_000, |size| a_lambda_with_parameters(size, true));
}

#[test]
fn a_function_of_many_that_is_given_costs_what_it_is() {
    grows_with_the_program(4_000, a_function_of_many_that_is_given);
}

#[test]
fn conditions_in_conditions_cost_what_they_are() {
    grows_with_the_program(8_000, conditions_in_conditions);
}

#[test]
fn a_chain_of_calls_costs_what_it_is() {
    grows_with_the_program(80_000, |size| functions(size, false));
}

#[test]
fn a_ring_of_calls_costs_what_it_is() {
    grows_with_the_program(80_000, |size| functions(size, true));
}

#[test]
fn relations_cost_what_they_are() {
    grows_with_the_program(20_000, relations_in_each_other);
}
