//! What the policies of a table throw (§9.8(5)), and what a `sudo` switches off
//! (§21.5(1)): the two sets that a unit keeps for that, one program for each way
//! into them.

use super::world::{Draw, Has, P, Tabled, World, col};
use crate::hir::{Conversion, ExprId, ExprKind, Over};
use crate::ty::{DefId, PolicyAction, Ty};

/// A program with a table whose policy for reading throws `P`, and functions
/// that read it.
struct Guarded {
    w: World,
    a: DefId,
    p: DefId,
    table: Tabled,
    /// `fn load() -> int`: throws `A`, and `P` by the policy.
    load: DefId,
    all: Vec<(DefId, &'static str)>,
}

impl Guarded {
    fn new() -> Guarded {
        let mut w = World::new();
        let [a, p] = w.errors(["A", "P"]);
        let has = Has {
            policies: &[PolicyAction::Read],
            ..Has::default()
        };
        let table = w.table("Issue", &[col("n", Ty::INT)], has);
        let who = w.context("who", Ty::BOOL, |d| d.throws(p));
        w.policy(&table, 0, |d| d.context(who));
        let load = w.function("load", &[], Ty::INT, |d| {
            let (yes, error) = (d.yes(), d.made(a, vec![]));
            let require = d.require(yes, crate::hir::Otherwise::Error(error));
            let count = d.count(&table);
            d.then(vec![require], count)
        });
        let all = vec![(load, "A P")];
        Guarded {
            w,
            a,
            p,
            table,
            load,
            all,
        }
    }

    /// A function `() -> int`.
    fn case(
        &mut self,
        name: &str,
        expected: &'static str,
        draw: impl FnOnce(&mut Draw<'_>, &Names<'_>) -> ExprId,
    ) -> DefId {
        self.of_type(name, Ty::INT, expected, draw)
    }

    fn of_type(
        &mut self,
        name: &str,
        ty: Ty,
        expected: &'static str,
        draw: impl FnOnce(&mut Draw<'_>, &Names<'_>) -> ExprId,
    ) -> DefId {
        let names = Names {
            load: self.load,
            table: &self.table,
        };
        let def = self.w.function(name, &[], ty, |d| draw(d, &names));
        self.all.push((def, expected));
        def
    }

    fn check(self) {
        self.w.finish().have(&self.all);
    }
}

struct Names<'n> {
    load: DefId,
    table: &'n Tabled,
}

impl Names<'_> {
    fn load(&self, d: &mut Draw<'_>) -> ExprId {
        d.call(self.load, vec![])
    }

    fn batches(&self, d: &mut Draw<'_>) -> ExprId {
        let query = d.query(self.table);
        d.batches(query)
    }
}

/// `{ first; 1 }`.
fn and_one(d: &mut Draw<'_>, first: ExprId) -> ExprId {
    let (first, one) = (d.stmt(first), d.int());
    d.then(vec![first], one)
}

/// `first catch _ => 1`.
fn caught(d: &mut Draw<'_>, first: ExprId) -> ExprId {
    let one = d.int();
    d.catch(first, one)
}

// ── What a policy adds ─────────────────────────────────────────────────────

/// A policy brings what its condition throws, and `Forbidden` where it refuses
/// instead of hiding a row. An operation that meets none has neither.
#[test]
fn an_operation_throws_what_its_policies_do() {
    use PolicyAction::{Create, Read, Write};
    let mut w = World::new();
    let [r, u, c] = w.errors(["R", "U", "C"]);
    let has = Has {
        policies: &[Read, Write, Create],
        ..Has::default()
    };
    let guarded = w.table("Guarded", &[col("n", Ty::INT)], has);
    for (n, error) in [r, u, c].into_iter().enumerate() {
        w.policy(&guarded, n, |d| {
            let (thrown, yes) = (d.throws(error), d.yes());
            let thrown = d.stmt(thrown);
            d.then(vec![thrown], yes)
        });
    }
    let free = w.table("Free", &[col("n", Ty::INT)], Has::default());
    let new = |d: &mut Draw<'_>| {
        let one = d.int();
        vec![d.record(&[("n", one)])]
    };
    let mut all = Vec::new();
    let expected = [
        ("count", "R", "-"),
        ("insert", "Forbidden C", "-"),
        ("query.update", "Forbidden R U", "-"),
        ("query.delete", "R U", "-"),
        ("row.update", "Forbidden NotFound R U", "NotFound"),
    ];
    for (name, of_guarded, of_free) in expected {
        for (table, expected) in [(&guarded, of_guarded), (&free, of_free)] {
            let def = w.function(name, &[("row", table.row)], Ty::INT, |d| match name {
                "count" => d.count(table),
                "insert" => {
                    let new = new(d);
                    d.of_table(table, name, new, Ty::INT)
                }
                "row.update" => {
                    let (row, new) = (d.param(0), new(d));
                    d.of_value(row, "update", new, Ty::INT)
                }
                "query.update" => {
                    let (query, new) = (d.query(table), new(d));
                    d.of_value(query, "update", new, Ty::INT)
                }
                _ => {
                    let query = d.query(table);
                    d.of_value(query, "delete", vec![], Ty::INT)
                }
            });
            all.push((def, expected));
        }
    }
    w.finish().have(&all);
}

/// What the context of a policy throws is what the statement throws, by a name
/// too.
#[test]
fn an_arm_takes_what_a_policy_throws() {
    let mut g = Guarded::new();
    let (a, p) = (g.a, g.p);
    g.case("takes_p", "A", |d, names| {
        let load = names.load(d);
        d.takes(load, p)
    });
    g.case("takes_a", "P", |d, names| {
        let load = names.load(d);
        d.takes(load, a)
    });
    g.case("takes_all", "-", |d, names| {
        let load = names.load(d);
        caught(d, load)
    });
    g.check();
}

/// All that comes out of a condition is the policy's, what a stream throws in it
/// too: `sudo` sends the statement without any of it.
#[test]
fn a_condition_that_reads_a_stream_is_switched_off() {
    let mut w = World::new();
    let [a, b] = w.errors(["A", "B"]);
    let has = Has {
        policies: &[PolicyAction::Read],
        ..Has::default()
    };
    let table = w.table("Issue", &[col("n", Ty::INT)], has);
    let numbers = w.types().stream(Ty::INT);
    let numbers = w.function("numbers", &[], numbers, |d| {
        let (yes, error) = (d.yes(), d.made(b, vec![]));
        let require = d.require(yes, crate::hir::Otherwise::Error(error));
        let all = d.stream(|d, _| d.throws(a));
        d.then(vec![require], all)
    });
    w.policy(&table, 0, |d| {
        let all = d.call(numbers, vec![]);
        let all = d.collect(all);
        let (all, yes) = (d.stmt(all), d.yes());
        d.then(vec![all], yes)
    });
    let count = w.function("count", &[], Ty::INT, |d| d.count(&table));
    let in_sudo = w.function("in_sudo", &[], Ty::INT, |d| {
        let count = d.count(&table);
        d.sudo(count)
    });
    // Nor does it come later: the statement has been sent when the `catch` is
    // over, whatever leaves that.
    let calm = w.function("calm", &[], Ty::INT, |d| d.int());
    let thunk = w.types().function(&[], Ty::INT);
    let in_catch = w.function("in_catch", &[], thunk, |d| {
        let (count, calm, other) = (d.count(&table), d.named(calm), d.named(calm));
        let count = d.stmt(count);
        let block = d.then(vec![count], calm);
        d.catch(block, other)
    });
    w.finish()
        .have(&[(count, "A B"), (in_sudo, "- | -"), (in_catch, "-")]);
}

/// The same of what no `sudo` in the condition could switch off: a function that
/// meets policies and is only named there. For the statement it is what the
/// policy throws.
#[test]
fn a_condition_that_names_a_function_is_switched_off() {
    let mut g = Guarded::new();
    let has = Has {
        policies: &[PolicyAction::Read],
        ..Has::default()
    };
    let other = g.w.table("Other", &[col("n", Ty::INT)], has);
    let load = g.load;
    g.w.policy(&other, 0, |d| {
        let load = d.named(load);
        let (load, yes) = (d.stmt(load), d.yes());
        d.then(vec![load], yes)
    });
    let count = g.case("count", "A P", |d, _| d.count(&other));
    g.case("in_sudo", "- | -", |d, _| {
        let count = d.count(&other);
        d.sudo(count)
    });
    g.case("called_in_sudo", "- | -", |d, _| {
        let count = d.call(count, vec![]);
        d.sudo(count)
    });
    g.check();
}

// ── `sudo` ─────────────────────────────────────────────────────────────────

/// It switches off what policies do in what it runs, and nothing else.
#[test]
fn a_sudo_takes_what_policies_throw() {
    let mut g = Guarded::new();
    let p = g.p;
    g.case("around_a_statement", "- | -", |d, names| {
        let count = d.count(names.table);
        d.sudo(count)
    });
    g.case("around_a_call", "A | A", |d, names| {
        let load = names.load(d);
        d.sudo(load)
    });
    g.case("of_a_function", "A", |d, names| {
        let load = d.named(names.load);
        d.sudo_of(load)
    });
    let retry = g.w.runner("app", "retry");
    g.case("around_a_block", "A | A | A", |d, names| {
        let load = names.load(d);
        let block = d.thunk(load);
        let run = d.run(retry, block);
        d.sudo(run)
    });
    // What a context throws that the program reads itself has nothing to do
    // with policies.
    let who = g.w.context("whose", Ty::INT, |d| d.throws(p));
    g.case("around_a_context", "P | P", |d, _| {
        let who = d.context(who);
        d.sudo(who)
    });
    g.check();
}

/// What was only named, or was given to something that may keep it, may run when
/// the `sudo` is over.
#[test]
fn a_sudo_does_not_reach_what_may_run_later() {
    let mut g = Guarded::new();
    let thunk = g.w.types().function(&[], Ty::INT);
    let apply = g.w.function("apply", &[("f", thunk)], Ty::INT, |d| {
        let f = d.param(0);
        d.call_value(f, vec![])
    });
    g.case("named", "A P | A P", |d, names| {
        let load = d.named(names.load);
        let block = and_one(d, load);
        d.sudo(block)
    });
    g.case("handed_on", "A P | A P", |d, names| {
        let load = d.named(names.load);
        let applied = d.call(apply, vec![load]);
        d.sudo(applied)
    });
    g.case("a_block_handed_on", "P | P | P", |d, names| {
        let count = d.count(names.table);
        let block = d.thunk(count);
        let applied = d.call(apply, vec![block]);
        d.sudo(applied)
    });
    // A name counts by itself where the function is only kept (§9.8(2)).
    g.case("kept", "A P | A P", |d, names| {
        let load = d.named(names.load);
        let ty = d.ty(load);
        let ty = d.w.types().nullable(ty);
        let load = d.converted(load, Conversion::Nullable, ty);
        let kept = d.hand("web_limits", "rate", load);
        let block = and_one(d, kept);
        d.sudo(block)
    });
    // The lambda was made before, and may run anywhere.
    g.case("of_a_let", "P | P", |d, names| {
        let count = d.count(names.table);
        let block = d.thunk(count);
        let (stmt, f) = d.let_("f", block);
        let f = d.local(f);
        let run = d.sudo_of(f);
        d.then(vec![stmt], run)
    });
    // One place may call a function and name it, and has it in both ways then,
    // whichever comes first.
    g.case("called_and_named", "A P | A P", |d, names| {
        let (called, named) = (names.load(d), d.named(names.load));
        let (called, named) = (d.stmt(called), d.stmt(named));
        let one = d.int();
        let block = d.then(vec![called, named], one);
        d.sudo(block)
    });
    g.case("named_and_called", "A P | A P", |d, names| {
        let (named, called) = (d.named(names.load), names.load(d));
        let named = d.stmt(named);
        let block = d.then(vec![named], called);
        d.sudo(block)
    });
    // The caller of this has all of it, with nothing left to switch off.
    let named = g.case("names", "A P", |d, names| {
        let load = d.named(names.load);
        and_one(d, load)
    });
    g.case("around_who_names", "A P | A P", |d, _| {
        let named = d.call(named, vec![]);
        d.sudo(named)
    });
    // However far away that is.
    let calls = g.case("calls_who_names", "A P", |d, _| d.call(named, vec![]));
    g.case("around_who_calls_who_names", "A P | A P", |d, _| {
        let called = d.call(calls, vec![]);
        d.sudo(called)
    });
    g.check();
}

/// A function value that the `sudo` runs runs in it.
#[test]
fn a_sudo_reaches_a_function_value() {
    let mut g = Guarded::new();
    let thunk = g.w.types().function(&[], Ty::INT);
    let list = g.w.types().list(thunk);
    let load = g.load;
    let all = [("all", list)];
    let first = |d: &mut Draw<'_>| {
        let subject = d.param(0);
        let at = crate::hir::At::One(d.int());
        let first = d.expr(thunk, crate::hir::ExprKind::Index { subject, at });
        d.call_value(first, vec![])
    };
    let outside = g.w.function("outside", &all, Ty::INT, first);
    let inside = g.w.function("inside", &all, Ty::INT, |d| {
        let run = first(d);
        d.sudo(run)
    });
    let uses = g.w.function("uses", &[], Ty::INT, |d| {
        let load = d.named(load);
        and_one(d, load)
    });
    g.all
        .extend([(outside, "A P"), (inside, "A | A"), (uses, "A P")]);
    g.check();
}

/// A `sudo` in a `catch`, and the reverse.
#[test]
fn a_sudo_and_a_catch_take_each_their_own() {
    let mut g = Guarded::new();
    let (a, p) = (g.a, g.p);
    g.case("sudo_in_catch", "- | A", |d, names| {
        let load = names.load(d);
        let sudo = d.sudo(load);
        d.takes(sudo, a)
    });
    g.case("sudo_in_catch_for_p", "A | A", |d, names| {
        let load = names.load(d);
        let sudo = d.sudo(load);
        d.takes(sudo, p)
    });
    g.case("catch_in_sudo", "- | -", |d, names| {
        let load = names.load(d);
        let load = d.takes(load, a);
        d.sudo(load)
    });
    g.case("handler_in_sudo", "- | -", |d, names| {
        let (load, count) = (names.load(d), d.count(names.table));
        let load = d.catch(load, count);
        d.sudo(load)
    });
    g.case("sudo_in_handler", "- | -", |d, names| {
        let (load, count) = (names.load(d), d.count(names.table));
        let sudo = d.sudo(count);
        d.catch(load, sudo)
    });
    // A `catch` takes what nothing switches off as well.
    g.case("names_in_catch", "- | A P", |d, names| {
        let load = d.named(names.load);
        let block = and_one(d, load);
        let sudo = d.sudo(block);
        caught(d, sudo)
    });
    g.check();
}

/// No policy is in force in a test (§29.6(2)), but for what runs when it is over.
#[test]
fn a_test_has_no_policies() {
    let mut g = Guarded::new();
    let load = g.load;
    let table = &g.table;
    let test = g.w.test(|d| {
        let (load, count) = (d.call(load, vec![]), d.count(table));
        let stmts = vec![d.stmt(load), d.stmt(count)];
        d.block(stmts, None)
    });
    let names = g.w.test(|d| {
        let load = d.named(load);
        d.only(load)
    });
    g.all.extend([(test, "A"), (names, "A P")]);
    g.check();
}

/// What a `sudo` yields may be sent when it is over.
#[test]
fn a_query_leaves_a_sudo_with_its_policies() {
    let mut g = Guarded::new();
    let query = g.w.types().query(g.table.row);
    g.of_type("query", query, "P | P", |d, names| {
        let query = d.query(names.table);
        d.sudo(query)
    });
    g.check();
}

/// A producer runs when somebody reads, and has all policies then.
#[test]
fn a_producer_leaves_a_sudo_with_its_policies() {
    let mut g = Guarded::new();
    g.case("producer", "A P | A P | A P", |d, names| {
        let load = names.load(d);
        let all = d.stream(|_, _| load);
        let all = and_one(d, all);
        d.sudo(all)
    });
    // Also those of a function that it only names.
    g.case("names_in_a_producer", "A P | A P | A P", |d, names| {
        let load = d.named(names.load);
        let load = and_one(d, load);
        let all = d.stream(|_, _| load);
        let all = and_one(d, all);
        d.sudo(all)
    });
    g.check();
}

// ── Streams of rows ────────────────────────────────────────────────────────

/// `{ for rows in all { }; 1 }`.
fn read_up(d: &mut Draw<'_>, all: ExprId) -> ExprId {
    let read = d.read(all);
    and_one(d, read)
}

/// The statements of one that is read in a `sudo` are sent there. If it may be
/// read after it, they meet the policies (§18.7).
#[test]
fn a_stream_of_rows_is_read_in_a_sudo_or_after_it() {
    let mut g = Guarded::new();
    g.case("read_in", "- | -", |d, names| {
        let all = names.batches(d);
        let read = read_up(d, all);
        d.sudo(read)
    });
    g.case("read_after", "P | P", |d, names| {
        let all = names.batches(d);
        let all = d.sudo(all);
        read_up(d, all)
    });
    g.case("read_after_the_response", "P | - | P", |d, names| {
        let all = names.batches(d);
        let (stmt, all) = d.let_("all", all);
        let all = d.local(all);
        let read = read_up(d, all);
        let block = d.thunk(read);
        let later = d.hand("held", "after_response", block);
        let block = {
            let stmts = vec![stmt, d.stmt(later)];
            let one = d.int();
            d.then(stmts, one)
        };
        d.sudo(block)
    });
    g.check();
}

/// The same for a `catch`, and it takes what is thrown at once where the
/// statement stands.
#[test]
fn a_stream_of_rows_throws_when_it_is_read() {
    let mut g = Guarded::new();
    let rows = g.w.types().list(g.table.row);
    let stream = g.w.types().stream(rows);
    let given = g.w.function("given", &[], stream, |d| {
        let nothing = d.wrong(vec![]);
        d.throw(nothing)
    });
    g.of_type("made", stream, "P", |d, names| names.batches(d));
    g.of_type("bound", stream, "P", |d, names| {
        let (all, other) = (names.batches(d), d.call(given, vec![]));
        d.catch(all, other)
    });
    let p = g.p;
    g.of_type("bound_with_an_arm", stream, "P", |d, names| {
        let (all, other) = (names.batches(d), d.call(given, vec![]));
        d.arms(all, vec![(P::Is(p), None, other)])
    });
    g.case("read_up", "-", |d, names| {
        let all = names.batches(d);
        let read = read_up(d, all);
        caught(d, read)
    });
    // A test meets no policy, but whoever reads when it is over does.
    let table = &g.table;
    let test = g.w.test(|d| {
        let query = d.query(table);
        let all = d.batches(query);
        let (stmt, all) = d.let_("all", all);
        let all = d.local(all);
        let read = read_up(d, all);
        let block = d.thunk(read);
        let later = d.hand("held", "after_response", block);
        d.then(vec![stmt], later)
    });
    g.all.push((test, "P | -"));
    g.check();
}

/// A relation in the condition of the query is followed when the rows are read.
/// Where it has to lead to a row, a policy that hides that one refuses, and the
/// `Forbidden` is for whoever reads, like what the policy throws.
#[test]
fn a_relation_of_a_stream_of_rows_refuses_when_it_is_read() {
    let mut g = Guarded::new();
    let owner = g.table.row;
    let notes = g.w.table("Note", &[col("issue", owner)], Has::default());
    let rows = g.w.types().list(notes.row);
    let stream = g.w.types().stream(rows);
    let given = g.w.function("given", &[], stream, |d| {
        let nothing = d.wrong(vec![]);
        d.throw(nothing)
    });
    let row = notes.row;
    let made = |d: &mut Draw<'_>| {
        let condition = d.lambda(&[("note", row)], |d, params| {
            let subject = d.local(params[0]);
            let name = d.w.p.name("issue");
            let issue = d.expr(owner, ExprKind::Relation { subject, name });
            let (n, one) = (d.field(issue, "n", Ty::INT), d.int());
            d.equal(n, one)
        });
        let query = d.where_(&notes, condition);
        d.batches(query)
    };
    let both = "Forbidden P | Forbidden P";
    g.of_type("made", stream, both, |d, _| made(d));
    g.of_type("bound", stream, both, |d, _| {
        let (all, other) = (made(d), d.call(given, vec![]));
        d.catch(all, other)
    });
    g.of_type(
        "in_a_sudo",
        stream,
        "Forbidden P | Forbidden P | Forbidden P",
        |d, _| {
            let all = made(d);
            d.sudo(all)
        },
    );
    g.case("read_up", "- | Forbidden P", |d, _| {
        let all = made(d);
        let read = read_up(d, all);
        caught(d, read)
    });
    g.check();
}

/// A `catch` in an argument of the query was over before anything was sent, and
/// takes what was thrown there, whenever the rows are read.
#[test]
fn a_catch_in_an_argument_takes_what_is_thrown_there() {
    let mut g = Guarded::new();
    let (a, b) = (g.a, g.w.error("B"));
    let row = g.table.row;
    let rows = g.w.types().list(row);
    let stream = g.w.types().stream(rows);
    let risky = g.w.function("risky", &[], Ty::BOOL, |d| d.throws(a));
    let wild = g.w.function("wild", &[], Ty::BOOL, |d| d.throws(b));
    g.of_type("later", stream, "P B | B", |d, names| {
        let open = d.lambda(&[("row", row)], |d, _| {
            let (risky, yes) = (d.call(risky, vec![]), d.yes());
            let taken = d.catch(risky, yes);
            let (taken, wild) = (d.stmt(taken), d.call(wild, vec![]));
            d.then(vec![taken], wild)
        });
        let query = d.where_(names.table, open);
        d.batches(query)
    });
    g.check();
}

/// Lenient, as `calls` is (SFI-557): a function of the program has built the
/// query, and what is asked in its condition is a part of each statement of the
/// stream. The policies of that count where the function is called, and a `catch`
/// around the call takes them, though the statements are sent when somebody
/// reads. Those of the table itself stand at the stream.
#[test]
fn a_catch_takes_the_policies_of_a_query_that_a_function_built() {
    let mut g = Guarded::new();
    let q = g.w.error("Q");
    let has = Has {
        policies: &[PolicyAction::Read],
        ..Has::default()
    };
    let other = g.w.table("Other", &[col("n", Ty::INT)], has);
    g.w.policy(&other, 0, |d| {
        let (thrown, yes) = (d.throws(q), d.yes());
        let thrown = d.stmt(thrown);
        d.then(vec![thrown], yes)
    });
    let row = g.table.row;
    let query = g.w.types().query(row);
    let rows = g.w.types().list(row);
    let stream = g.w.types().stream(rows);
    // `Issue.where(i => Other.where(o => o.n == i.n).exists())`.
    let condition = |d: &mut Draw<'_>| {
        d.lambda(&[("i", row)], |d, i| {
            let same = d.lambda(&[("o", other.row)], |d, o| {
                let [i, o] = [i[0], o[0]].map(|row| {
                    let row = d.local(row);
                    d.field(row, "n", Ty::INT)
                });
                d.equal(o, i)
            });
            let others = d.where_(&other, same);
            d.of_value(others, "exists", vec![], Ty::BOOL)
        })
    };
    let find = g.of_type("find", query, "P Q | - | Q", |d, names| {
        let condition = condition(d);
        d.where_(names.table, condition)
    });
    let given = g.w.function("given", &[], stream, |d| {
        let nothing = d.wrong(vec![]);
        d.throw(nothing)
    });
    g.of_type("open", stream, "P Q", |d, _| {
        let all = d.call(find, vec![]);
        d.batches(all)
    });
    g.of_type("lenient", stream, "P", |d, _| {
        let all = d.call(find, vec![]);
        let (all, other) = (d.batches(all), d.call(given, vec![]));
        d.catch(all, other)
    });
    // In one function it is seen that both come later.
    g.of_type("strict", stream, "P Q | - | Q", |d, names| {
        let condition = condition(d);
        let all = d.where_(names.table, condition);
        let (all, other) = (d.batches(all), d.call(given, vec![]));
        d.catch(all, other)
    });
    g.check();
}

/// A `for` over a query is a statement.
#[test]
fn a_loop_over_a_query_meets_the_policies() {
    let mut g = Guarded::new();
    g.case("loop", "P", |d, names| {
        let all = d.query(names.table);
        let row = names.table.row;
        let name = d.w.p.name("row");
        let span = d.w.span;
        let local = d.b.local(name, row, span, crate::hir::LocalOrigin::For);
        let body = d.block(vec![], None);
        let kind = crate::hir::ExprKind::For {
            over: Over::Query(all),
            names: vec![local],
            body,
            yields: false,
        };
        let each = d.expr(Ty::VOID, kind);
        and_one(d, each)
    });
    g.check();
}

/// An error may come by a policy and without one. A `sudo` takes the one, and the
/// other is left, whichever is met first.
#[test]
fn an_error_can_come_with_a_policy_and_without() {
    let mut g = Guarded::new();
    let p = g.p;
    let risky = g.w.thrower("risky", p);
    let first = g.case("policy_first", "P", |d, names| {
        let (count, risky) = (d.count(names.table), d.call(risky, vec![]));
        let count = d.stmt(count);
        d.then(vec![count], risky)
    });
    let last = g.case("policy_last", "P", |d, names| {
        let (risky, count) = (d.call(risky, vec![]), d.count(names.table));
        let risky = d.stmt(risky);
        d.then(vec![risky], count)
    });
    let both = [first, last].map(|def| {
        g.case("in_sudo", "P | P", |d, _| {
            let called = d.call(def, vec![]);
            d.sudo(called)
        })
    });
    // Without the one that needs no policy nothing is left.
    g.case("without", "- | -", |d, _| {
        let (called, one) = (d.call(both[0], vec![]), d.int());
        let caught = d.catch(called, one);
        d.sudo(caught)
    });
    g.check();
}
