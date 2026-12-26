//! Which `require` may stand without an error (§9.5(3)): one program for each
//! way in which a condition reads a context, and for each silence. The slots
//! that are asked are filled in by hand.

use super::fold::fold_requires;
use super::world::{Draw, Has, Made, Tabled, World, col};
use crate::calls::library::Library;
use crate::calls::{Gaps, Order};
use crate::errors::check_bare_requires;
use crate::hir::fixtures;
use crate::hir::{
    ArgValue, At, BodyOwner, ContextRef, ExprId, ExprKind, LambdaId, Otherwise, Slots, StmtKind,
};
use crate::ty::{DefId, Id, ParamForm, PolicyAction, Ty, TypeRef};
use ryo_base::{Diagnostic, Severity, Span};

/// What a slot about contexts is set to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Unknown,
    None,
    /// The context `who`.
    Who,
}

use Slot::{None as Empty, Unknown, Who};

/// A program with a context, functions that read it by themselves, by policies
/// or not at all, and tables with a policy that reads it or not.
struct Asked {
    w: World,
    who: DefId,
    /// `() -> bool`: `contexts` and `policy_contexts` are said by the names.
    calm: DefId,
    reads: DefId,
    meets: DefId,
    guarded: Tabled,
    free: Tabled,
    /// The functions that are tested, with where their `require` stands and
    /// whether it has a report.
    all: Vec<(Span, bool)>,
    /// The slots `contexts` and `policy_contexts` of a body, or of one of its
    /// lambdas, that are not empty.
    set: Vec<(BodyOwner, Option<usize>, [Slot; 2])>,
}

impl Asked {
    fn new() -> Asked {
        let mut w = World::new();
        let who = w.context("who", Ty::BOOL, |d| d.yes());
        let [calm, reads, meets] =
            ["calm", "reads", "meets"].map(|name| w.function(name, &[], Ty::BOOL, |d| d.yes()));
        let [guarded, free] = ["Guarded", "Free"].map(|name| {
            let has = Has {
                policies: &[PolicyAction::Read],
                ..Has::default()
            };
            let table = w.table(name, &[col("n", Ty::INT)], has);
            w.policy(&table, 0, |d| d.yes());
            table
        });
        let set = vec![
            (BodyOwner::Def(reads), None, [Who, Empty]),
            (BodyOwner::Def(meets), None, [Empty, Who]),
            (BodyOwner::Site(guarded.policies[0]), None, [Who, Empty]),
        ];
        Asked {
            w,
            who,
            calm,
            reads,
            meets,
            guarded,
            free,
            all: Vec::new(),
            set,
        }
    }

    /// A function in which one `require` stands, with a place of its own.
    fn at(
        &mut self,
        name: &str,
        params: &[(&str, Ty)],
        is_reported: bool,
        draw: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> DefId {
        let before = self.w.span;
        self.w.span = self.w.next_place();
        self.all.push((self.w.span, is_reported));
        let def = self.w.function(name, params, Ty::INT, draw);
        self.w.span = before;
        def
    }

    /// `fn name() -> int { require condition; 1 }`.
    fn case(
        &mut self,
        name: &str,
        is_reported: bool,
        condition: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> DefId {
        self.at(name, &[], is_reported, |d| {
            let condition = condition(d);
            bare(d, condition)
        })
    }

    /// `fn name() -> int { sudo { require condition; 1 } }`.
    fn in_sudo(
        &mut self,
        name: &str,
        is_reported: bool,
        condition: impl FnOnce(&mut Draw<'_>) -> ExprId,
    ) -> DefId {
        self.at(name, &[], is_reported, |d| {
            let condition = condition(d);
            let block = bare(d, condition);
            d.sudo(block)
        })
    }

    fn lambda(&mut self, def: DefId, lambda: usize, slots: [Slot; 2]) {
        self.set.push((BodyOwner::Def(def), Some(lambda), slots));
    }

    /// Finishes the program, and fills the slots.
    fn made(self) -> (Made, Vec<(Span, bool)>) {
        let mut made = self.w.finish();
        let ids: Vec<_> = made.program.bodies().ids().collect();
        for id in ids {
            let body = made.program.body_mut(id);
            body.slots = Slots::empty();
            for lambda in body.lambdas().ids().collect::<Vec<_>>() {
                *body.lambda_slots_mut(lambda) = Slots::empty();
            }
        }
        let who = self.who;
        let of = |slot| match slot {
            Unknown => None,
            Empty => Some(Vec::new()),
            Who => Some(vec![ContextRef::Def(who)]),
        };
        for (owner, lambda, [contexts, policy_contexts]) in self.set {
            let id = made.only(owner);
            let body = made.program.body_mut(id);
            let slots = match lambda {
                None => &mut body.slots,
                Some(n) => body.lambda_slots_mut(LambdaId::new(n)),
            };
            slots.contexts = of(contexts);
            slots.policy_contexts = of(policy_contexts);
        }
        (made, self.all)
    }

    /// Checks which functions have a report, and says their names.
    fn check(self) {
        let (made, all) = self.made();
        let expected = all.iter().filter(|(_, is_reported)| *is_reported);
        let expected: Vec<Span> = expected.map(|(span, _)| *span).collect();
        let found: Vec<Span> = reports(&made).iter().map(Diagnostic::span).collect();
        let name = |span: &Span| {
            let program = &made.program;
            let mut defs = program.defs().iter();
            let def = defs.find(|(_, def)| def.span.start() == span.start());
            let (def, _) = def.expect("each has a place of its own");
            program.types.path(def).to_owned()
        };
        let names = |all: &[Span]| all.iter().map(name).collect::<Vec<_>>();
        assert_eq!(names(&found), names(&expected));
    }
}

/// They are those that the rules give, which are asked beside.
fn reports(made: &Made) -> Vec<Diagnostic> {
    let calls = made.calls();
    let gaps = Gaps::of(&calls, &Order::of(&calls));
    let reports = check_bare_requires(&calls, &gaps);
    let found: Vec<Span> = reports.iter().map(Diagnostic::span).collect();
    assert_eq!(found, fold_requires(&calls, &gaps));
    made.inferred();
    reports
}

/// `{ require condition; 1 }`.
fn bare(d: &mut Draw<'_>, condition: ExprId) -> ExprId {
    let (require, one) = (d.require(condition, Otherwise::Bare), d.int());
    d.then(vec![require], one)
}

/// `{ first; true }`.
fn and_yes(d: &mut Draw<'_>, first: ExprId) -> ExprId {
    let (first, yes) = (d.stmt(first), d.yes());
    d.then(vec![first], yes)
}

// ── What a report says ─────────────────────────────────────────────────────

#[test]
fn a_report_says_what_is_missing() {
    let mut asked = Asked::new();
    asked.case("wrong", true, |d| d.yes());
    let place = asked.all[0].0;
    let (made, _) = asked.made();
    let [report] = &reports(&made)[..] else {
        panic!("there is one report");
    };
    assert_eq!(report.code().to_string(), "ERR0001");
    assert_eq!(report.rule(), "R-9.5-3");
    assert_eq!(report.severity(), Severity::Error);
    assert_eq!(report.span(), place);
    assert_eq!(
        report.message(),
        "this `require` names no error, and its condition reads no context"
    );
    let [hint] = report.hints() else {
        panic!("there is one hint");
    };
    assert!(hint.starts_with("name the error after `else`"));
}

/// One that says what it throws needs no context.
#[test]
fn another_require_is_no_matter() {
    let mut asked = Asked::new();
    let a = asked.w.error("A");
    for (n, name) in ["error", "message", "refused"].into_iter().enumerate() {
        asked.at(name, &[], false, |d| {
            let otherwise = match n {
                0 => Otherwise::Error(d.made(a, vec![])),
                1 => Otherwise::Message(d.text()),
                _ => Otherwise::Error(d.wrong(vec![])),
            };
            let yes = d.yes();
            let (require, one) = (d.require(yes, otherwise), d.int());
            d.then(vec![require], one)
        });
    }
    asked.check();
}

// ── What reads a context ───────────────────────────────────────────────────

#[test]
fn a_condition_may_name_a_context() {
    let mut asked = Asked::new();
    let who = asked.who;
    asked.case("who", false, |d| d.context(who));
    asked.case("req", false, |d| {
        let req = d.request();
        and_yes(d, req)
    });
    // It has to be the condition that does.
    asked.at("beside", &[], true, |d| {
        let (who, yes) = (d.context(who), d.yes());
        let (who, rest) = (d.stmt(who), bare(d, yes));
        d.then(vec![who], rest)
    });
    asked.check();
}

#[test]
fn a_condition_may_call_or_name_what_reads_one() {
    let mut asked = Asked::new();
    let (calm, reads, meets) = (asked.calm, asked.reads, asked.meets);
    for (def, name, is_reported) in [
        (calm, "calm", true),
        (reads, "reads", false),
        (meets, "meets", false),
    ] {
        asked.case(&format!("calls_{name}"), is_reported, |d| {
            d.call(def, vec![])
        });
        asked.case(&format!("names_{name}"), is_reported, |d| {
            let def = d.named(def);
            and_yes(d, def)
        });
    }
    asked.check();
}

/// It is enough that it is given it, wherever.
#[test]
fn a_condition_may_give_what_reads_one() {
    let mut asked = Asked::new();
    let retry = asked.w.runner("app", "retry");
    let thunk = asked.w.types().function(&[], Ty::BOOL);
    let apply = asked
        .w
        .function("apply", &[("f", thunk)], Ty::BOOL, |d| d.yes());
    let (calm, reads, meets) = (asked.calm, asked.reads, asked.meets);
    for (def, name, is_reported) in [
        (calm, "calm", true),
        (reads, "reads", false),
        (meets, "meets", false),
    ] {
        asked.case(&format!("library_{name}"), is_reported, |d| {
            let def = d.named(def);
            d.run(retry, def)
        });
        asked.case(&format!("handed_{name}"), is_reported, |d| {
            let def = d.named(def);
            d.call(apply, vec![def])
        });
        asked.case(&format!("after_commit_{name}"), is_reported, |d| {
            let def = d.named(def);
            let later = d.hand("held", "after_commit", def);
            and_yes(d, later)
        });
    }
    asked.check();
}

/// What is in a lambda is asked of the slots of the lambda, and not of its
/// nodes.
#[test]
fn a_condition_may_give_a_lambda_that_reads_one() {
    let mut asked = Asked::new();
    let retry = asked.w.runner("app", "retry");
    for (name, slots, is_reported) in [
        ("neither", [Empty, Empty], true),
        ("contexts", [Who, Empty], false),
        ("policy_contexts", [Empty, Who], false),
    ] {
        let def = asked.case(name, is_reported, |d| {
            let yes = d.yes();
            let block = d.thunk(yes);
            d.run(retry, block)
        });
        asked.lambda(def, 0, slots);
    }
    let who = asked.who;
    asked.case("not_its_nodes", true, |d| {
        let who = d.context(who);
        let block = d.thunk(who);
        d.run(retry, block)
    });
    asked.check();
}

/// `fs[0]()`: whatever a function of the type is that somebody uses as a value.
#[test]
fn a_condition_may_call_a_function_value() {
    for (used, is_reported) in [("calm", true), ("reads", false), ("meets", false)] {
        let mut asked = Asked::new();
        let def = match used {
            "calm" => asked.calm,
            "reads" => asked.reads,
            _ => asked.meets,
        };
        let thunk = asked.w.types().function(&[], Ty::BOOL);
        let list = asked.w.types().list(thunk);
        asked.w.function("uses", &[], Ty::BOOL, |d| {
            let def = d.named(def);
            and_yes(d, def)
        });
        // What is found out for the first counts for all.
        for name in ["calls", "calls_too"] {
            asked.at(name, &[("all", list)], is_reported, |d| {
                let subject = d.param(0);
                let at = At::One(d.int());
                let first = d.expr(thunk, ExprKind::Index { subject, at });
                let called = d.call_value(first, vec![]);
                bare(d, called)
            });
        }
        // Whoever gives a parameter answers for it.
        asked.at("calls_param", &[("f", thunk)], true, |d| {
            let f = d.param(0);
            let called = d.call_value(f, vec![]);
            bare(d, called)
        });
        asked.check();
    }
}

/// The reading of a value from outside may run a default that reads one,
/// however deep it is.
#[test]
fn a_condition_may_decode_what_reads_one() {
    let mut asked = Asked::new();
    let decode = asked.w.entry("json", "decode", &[], &["T"], |_, own| {
        (vec![ParamForm::Type(0)], own[0])
    });
    let decodes = |asked: &mut Asked, ty: Ty, name: &str, is_reported| {
        asked.case(&format!("decodes{name}"), is_reported, |d| {
            let span = d.w.span;
            let given = ArgValue::Type(TypeRef { ty, span });
            let decoded = d.library(decode, &[ty], vec![given], ty);
            and_yes(d, decoded)
        });
    };
    let (calm, _) = asked.w.record_with_default("Calm", |d| d.int());
    decodes(&mut asked, calm, "Calm", true);
    for (name, slots, is_reported) in [
        ("Neither", [Empty, Empty], true),
        ("Contexts", [Who, Empty], false),
        ("PolicyContexts", [Empty, Who], false),
    ] {
        // Its slots say what it does, for all that is asked here.
        let (ty, site) = asked.w.record_with_default(name, |d| d.int());
        asked.set.push((BodyOwner::Site(site), None, slots));
        // As deep as it stands, between two with a default that reads nothing: one
        // that was asked about before, and one that was not.
        let mut types = vec![(ty, name.to_owned())];
        for depth in 1..5 {
            let (last, _) = types[depth - 1];
            let new = format!("Calm{depth}{name}");
            let (new, _) = asked.w.record_with_default(&new, |d| d.int());
            let fields = [("known", calm), ("of", last), ("new", new)];
            let fields = fields.map(|(name, ty)| asked.w.field(name, ty));
            let name = format!("Deep{depth}{name}");
            types.push((asked.w.record(&name, &fields), name));
        }
        for (ty, name) in types {
            decodes(&mut asked, ty, &name, is_reported);
        }
    }
    asked.check();
}

/// A statement brings the contexts of the policies that it meets.
#[test]
fn a_condition_may_send_a_statement_with_a_policy_that_reads_one() {
    let mut asked = Asked::new();
    let has = Has {
        policies: &[PolicyAction::Read],
        ..Has::default()
    };
    let nested = asked.w.table("Nested", &[col("n", Ty::INT)], has);
    asked.w.policy(&nested, 0, |d| d.yes());
    let site = BodyOwner::Site(nested.policies[0]);
    asked.set.push((site, None, [Empty, Who]));
    for (name, is_reported) in [("free", true), ("guarded", false), ("nested", false)] {
        let table = match name {
            "free" => &asked.free,
            "guarded" => &asked.guarded,
            _ => &nested,
        };
        let (row, def) = (table.row, table.def);
        let table = Tabled {
            def,
            row,
            defaults: Vec::new(),
            policies: Vec::new(),
            invariants: Vec::new(),
        };
        asked.case(name, is_reported, |d| {
            let count = d.count(&table);
            and_yes(d, count)
        });
    }
    asked.check();
}

// ── `sudo` ─────────────────────────────────────────────────────────────────

/// A `sudo` switches off what policies read. What is left of them is known of a
/// lambda in which they are off, and of nothing else that it runs.
#[test]
fn a_sudo_in_a_condition_reads_what_it_leaves() {
    let mut asked = Asked::new();
    for (name, def, is_reported) in [
        ("calm", asked.calm, true),
        ("reads", asked.reads, false),
        ("meets", asked.meets, true),
    ] {
        asked.case(&format!("of_{name}"), is_reported, |d| {
            let def = d.named(def);
            d.sudo_of(def)
        });
    }
    for (name, slots, is_reported) in [
        ("neither", [Empty, Empty], true),
        ("contexts", [Who, Empty], false),
        ("policy_contexts", [Empty, Who], false),
    ] {
        let block = asked.case(&format!("block_{name}"), is_reported, |d| {
            let yes = d.yes();
            d.sudo(yes)
        });
        asked.lambda(block, 0, slots);
    }
    let of_let = asked.at("of_a_let", &[], true, |d| {
        let yes = d.yes();
        let block = d.thunk(yes);
        let (stmt, f) = d.let_("f", block);
        let f = d.local(f);
        let run = d.sudo_of(f);
        let rest = bare(d, run);
        d.then(vec![stmt], rest)
    });
    asked.lambda(of_let, 0, [Empty, Who]);
    asked.check();
}

/// Where policies are off already, only what may come later has any.
#[test]
fn a_require_in_a_sudo_does_not_count_policies() {
    let mut asked = Asked::new();
    let (reads, meets) = (asked.reads, asked.meets);
    let guarded = Tabled {
        defaults: Vec::new(),
        policies: Vec::new(),
        invariants: Vec::new(),
        ..asked.guarded
    };
    let retry = asked.w.runner("app", "retry");
    let thunk = asked.w.types().function(&[], Ty::BOOL);
    let apply = asked
        .w
        .function("apply", &[("f", thunk)], Ty::BOOL, |d| d.yes());
    asked.in_sudo("counts", true, |d| {
        let count = d.count(&guarded);
        and_yes(d, count)
    });
    asked.in_sudo("calls_reads", false, |d| d.call(reads, vec![]));
    asked.in_sudo("calls_meets", true, |d| d.call(meets, vec![]));
    asked.in_sudo("names_meets", false, |d| {
        let meets = d.named(meets);
        and_yes(d, meets)
    });
    asked.in_sudo("gives_meets", true, |d| {
        let meets = d.named(meets);
        d.run(retry, meets)
    });
    asked.in_sudo("gives_reads", false, |d| {
        let reads = d.named(reads);
        d.run(retry, reads)
    });
    asked.in_sudo("hands_meets_on", false, |d| {
        let meets = d.named(meets);
        d.call(apply, vec![meets])
    });
    asked.in_sudo("stream_for_later", false, |d| {
        let query = d.query(&guarded);
        let all = d.batches(query);
        let (stmt, all) = d.let_("all", all);
        let all = d.local(all);
        let read = d.read(all);
        let (read, one) = (d.stmt(read), d.int());
        let block = d.then(vec![read], one);
        let block = d.thunk(block);
        let later = d.hand("held", "after_response", block);
        let (later, yes) = (d.stmt(later), d.yes());
        d.then(vec![stmt, later], yes)
    });
    asked.in_sudo("stream_for_now", true, |d| {
        let query = d.query(&guarded);
        let all = d.batches(query);
        let read = d.read(all);
        and_yes(d, read)
    });
    // In a test they are off as well.
    let before = asked.w.span;
    for is_named in [false, true] {
        asked.w.span = asked.w.next_place();
        asked.all.push((asked.w.span, !is_named));
        asked.w.test(|d| {
            let condition = match is_named {
                true => d.named(meets),
                false => d.count(&guarded),
            };
            let condition = and_yes(d, condition);
            let require = d.require(condition, Otherwise::Bare);
            d.block(vec![require], None)
        });
    }
    asked.w.span = before;
    asked.check();
}

/// A lambda in which policies are off reads what is left of them, as what it only
/// names does. That counts at a `sudo`, and in the condition itself. Where
/// policies are off around the `require`, it does not count of a lambda that is
/// over with its call, whoever runs that. It is what was decided for the time
/// being, and strict: the lambda reads the same in both.
#[test]
fn what_a_lambda_in_a_sudo_leaves_of_policies_counts_outside_of_one() {
    let mut asked = Asked::new();
    let meets = asked.meets;
    let retry = asked.w.runner("app", "retry");
    type Runs<'a> = &'a dyn Fn(&mut Draw<'_>, ExprId) -> ExprId;
    let runs: [(&str, Runs<'_>); 3] = [
        ("itself", &|_, named| named),
        ("by_sudo", &|d, named| d.sudo(named)),
        ("by_library", &|d, named| {
            let block = d.thunk(named);
            d.run(retry, block)
        }),
    ];
    for (name, run) in runs {
        let condition = |d: &mut Draw<'_>| {
            let meets = d.named(meets);
            let named = and_yes(d, meets);
            run(d, named)
        };
        let is_apart = name != "itself";
        let outside = asked.case(name, false, condition);
        let inside = asked.in_sudo(&format!("{name}_in_sudo"), is_apart, condition);
        if is_apart {
            asked.lambda(outside, 0, [Empty, Who]);
            asked.lambda(inside, 0, [Empty, Who]);
        }
        asked.lambda(inside, usize::from(is_apart), [Empty, Who]);
    }
    asked.check();
}

/// A message has the key of a row, which is looked up under the policy of its
/// table, or a field with a default. In a `sudo` only the default counts, as if
/// both stood in the condition themselves.
#[test]
fn a_message_in_a_sudo_does_not_count_policies() {
    let mut asked = Asked::new();
    let key = asked.w.types().id(asked.guarded.row);
    let key = asked.w.field("key", key);
    let by_key = asked.w.record("ByKey", &[key]);
    let mut defaulted = |name, slots| {
        let (ty, site) = asked.w.record_with_default(name, |d| d.int());
        asked.set.push((BodyOwner::Site(site), None, slots));
        ty
    };
    let reads = defaulted("Reads", [Who, Empty]);
    let meets = defaulted("Meets", [Empty, Who]);
    let each = asked
        .w
        .entry("sockets", "each", &[], &["In", "Out"], |w, own| {
            let conn = w.lib_ty("Socket", own);
            let block = w.types().function(&own[..1], Ty::INT);
            (
                vec![ParamForm::Value(conn), ParamForm::Value(block)],
                Ty::VOID,
            )
        });
    for (message, name, of_sudo) in [
        (by_key, "key", true),
        (reads, "reads", false),
        (meets, "meets", true),
    ] {
        let conn = asked.w.lib_ty("Socket", &[message, Ty::INT]);
        for is_in_sudo in [false, true] {
            let is_reported = is_in_sudo && of_sudo;
            let name = format!("{name}{is_in_sudo}");
            asked.at(&name, &[("conn", conn)], is_reported, |d| {
                let conn = d.param(0);
                let block = d.lambda(&[("m", message)], |d, _| d.int());
                let args = vec![ArgValue::Expr(conn), ArgValue::Expr(block)];
                let heard = d.library(each, &[message, Ty::INT], args, Ty::VOID);
                let condition = and_yes(d, heard);
                let block = bare(d, condition);
                match is_in_sudo {
                    true => d.sudo(block),
                    false => block,
                }
            });
        }
    }
    asked.check();
}

/// Nothing is known here of what the library reads.
#[test]
fn a_function_of_the_library_reads_nothing() {
    let mut asked = Asked::new();
    let odd = asked.w.plain("std.odd", "odd", &[], &[], Ty::BOOL);
    asked.case("odd", true, |d| d.library(odd, &[], vec![], Ty::BOOL));
    let ask = asked.w.client(Ty::BOOL);
    asked.case("ask", true, |d| d.call(ask, vec![]));
    asked.check();
}

// ── Silences ───────────────────────────────────────────────────────────────

/// Nothing is said where a slot is not known that could change the answer, and
/// one that could not is not asked.
#[test]
fn an_unknown_slot_is_passed_over() {
    let mut asked = Asked::new();
    let unknown = asked.w.function("unknown", &[], Ty::BOOL, |d| d.yes());
    let policies = asked.w.function("policies", &[], Ty::BOOL, |d| d.yes());
    for (def, slots) in [(unknown, [Unknown, Empty]), (policies, [Empty, Unknown])] {
        asked.set.push((BodyOwner::Def(def), None, slots));
    }
    asked.case("calls_unknown", false, |d| d.call(unknown, vec![]));
    asked.case("calls_policies", false, |d| d.call(policies, vec![]));
    asked.in_sudo("unknown_in_sudo", false, |d| d.call(unknown, vec![]));
    asked.in_sudo("policies_in_sudo", true, |d| d.call(policies, vec![]));
    asked.case("sudo_of_policies", true, |d| {
        let policies = d.named(policies);
        d.sudo_of(policies)
    });
    let retry = asked.w.runner("app", "retry");
    let lambda = asked.case("lambda", false, |d| {
        let yes = d.yes();
        let block = d.thunk(yes);
        d.run(retry, block)
    });
    asked.lambda(lambda, 0, [Unknown, Empty]);
    let own = asked.case("its_own", true, |d| d.yes());
    asked
        .set
        .push((BodyOwner::Def(own), None, [Unknown, Unknown]));
    let has = Has {
        policies: &[PolicyAction::Read],
        ..Has::default()
    };
    let table = asked.w.table("Unknown", &[col("n", Ty::INT)], has);
    asked.w.policy(&table, 0, |d| d.yes());
    let site = BodyOwner::Site(table.policies[0]);
    asked.set.push((site, None, [Unknown, Empty]));
    asked.case("statement", false, |d| {
        let count = d.count(&table);
        and_yes(d, count)
    });
    asked.check();
}

/// Where something was refused, the answer may be too small.
#[test]
fn a_gap_is_passed_over() {
    let mut asked = Asked::new();
    asked.case("in_the_condition", false, |d| d.wrong(vec![]));
    asked.at("beside", &[], false, |d| {
        let (wrong, yes) = (d.wrong(vec![]), d.yes());
        let (wrong, rest) = (d.stmt(wrong), bare(d, yes));
        d.then(vec![wrong], rest)
    });
    let broken = asked
        .w
        .function("broken", &[], Ty::BOOL, |d| d.wrong(vec![]));
    asked.case("calls", false, |d| d.call(broken, vec![]));
    // A lambda is a unit by itself: what is missing in it is missing there, and
    // what is missing beside it is not.
    let in_a_lambda = |d: &mut Draw<'_>, is_inside: bool| {
        let (wrong, yes) = (d.wrong(vec![]), d.yes());
        let (wrong, rest) = (d.stmt(wrong), bare(d, yes));
        let (inside, beside) = match is_inside {
            true => (vec![wrong], vec![]),
            false => (vec![], vec![wrong]),
        };
        let block = d.then(inside, rest);
        let block = d.thunk(block);
        let run = d.sudo_of(block);
        d.then(beside, run)
    };
    asked.at("in_a_lambda", &[], false, |d| in_a_lambda(d, true));
    asked.at("beside_a_lambda", &[], true, |d| in_a_lambda(d, false));
    asked.check();
}

// ── Where a `require` stands ───────────────────────────────────────────────

/// Each is looked at, in lambdas and guards too, and in the order of the bodies
/// and of what is in them.
#[test]
fn each_require_is_looked_at() {
    let mut asked = Asked::new();
    let who = asked.who;
    let (a, b) = (asked.w.next_place(), asked.w.span);
    let places = [a, b];
    asked.w.function("two", &[], Ty::INT, |d| {
        let mut stmts = Vec::new();
        for place in places {
            d.w.span = place;
            let yes = d.yes();
            stmts.push(d.require(yes, Otherwise::Bare));
        }
        let one = d.int();
        d.then(stmts, one)
    });
    asked.all.extend(places.map(|place| (place, true)));
    asked.at("in_a_lambda", &[], true, |d| {
        let yes = d.yes();
        let block = bare(d, yes);
        let block = d.thunk(block);
        let (block, one) = (d.stmt(block), d.int());
        d.then(vec![block], one)
    });
    asked.at("in_a_lambda_that_reads", &[], false, |d| {
        let who = d.context(who);
        let block = bare(d, who);
        let block = d.thunk(block);
        let (block, one) = (d.stmt(block), d.int());
        d.then(vec![block], one)
    });
    let mut in_guard = |is_reported: bool| {
        asked.w.span = asked.w.next_place();
        asked.all.push((asked.w.span, is_reported));
        asked.w.group(&[], |d| {
            let condition = match is_reported {
                true => d.yes(),
                false => d.context(who),
            };
            d.require(condition, Otherwise::Bare)
        });
    };
    in_guard(true);
    in_guard(false);
    expect(asked);
}

/// The reports are at these places and in this order.
fn expect(asked: Asked) {
    let (made, all) = asked.made();
    let found: Vec<Span> = reports(&made).iter().map(Diagnostic::span).collect();
    let expected = all.iter().filter(|(_, is_reported)| *is_reported);
    let expected: Vec<Span> = expected.map(|(span, _)| *span).collect();
    assert_eq!(found, expected);
}

/// What the condition of one has in it counts for that one, also if it is a
/// `require` itself.
#[test]
fn a_require_in_a_condition_counts_for_both() {
    // Each is a program by itself: a place is told of once, so in one program a
    // report that is wrong could hide behind another at the same place.
    for reads in [false, true] {
        let mut asked = Asked::new();
        let who = asked.who;
        let inner = asked.w.next_place();
        let outer = asked.w.span;
        asked.w.function("nested", &[], Ty::INT, |d| {
            d.w.span = inner;
            let condition = match reads {
                true => d.context(who),
                false => d.yes(),
            };
            let require = d.require(condition, Otherwise::Bare);
            let yes = d.yes();
            let condition = d.then(vec![require], yes);
            d.w.span = outer;
            bare(d, condition)
        });
        // The outer one starts first.
        asked.all.extend([(outer, !reads), (inner, !reads)]);
        expect(asked);
    }
}

/// All bodies of a generic function are one place. It has one report if one of
/// them reads no context, whichever that is.
#[test]
fn the_instances_of_a_body_have_one_report() {
    let types = [Ty::INT, Ty::STR, Ty::BOOL];
    for (reads, is_reported) in [
        ([true, true, true], false),
        ([false, true, true], true),
        ([true, false, true], true),
        ([false, false, false], true),
    ] {
        let mut asked = Asked::new();
        let who = asked.who;
        asked.w.span = asked.w.next_place();
        asked.all.push((asked.w.span, is_reported));
        asked.w.generic("generic", &types, |d, n| {
            let condition = match reads[n] {
                true => d.context(who),
                false => d.yes(),
            };
            bare(d, condition)
        });
        asked.check();
    }
}

// ── The fixtures ───────────────────────────────────────────────────────────

/// The slots of the completed fixtures are full, and each bare `require` in them
/// reads a context.
#[test]
fn the_fixtures_have_no_report() {
    let mut count = 0;
    for fixture in fixtures::all().into_iter().map(fixtures::complete) {
        let library = Library::of_fixture(&fixture.program, &fixture.library);
        let made = Made {
            program: fixture.program,
            library,
        };
        let bodies = made.program.bodies().iter();
        let stmts = bodies.flat_map(|(_, body)| body.stmts().iter());
        count += stmts
            .filter(|(_, stmt)| {
                matches!(
                    stmt.kind,
                    StmtKind::Require {
                        otherwise: Otherwise::Bare,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(reports(&made), [], "{}", fixture.name);
    }
    assert!(count > 0, "some fixture has one");
}
