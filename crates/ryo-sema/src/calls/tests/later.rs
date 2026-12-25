//! Streams of rows. Each list of them has a statement of its own, which is sent
//! when somebody reads (§18.7), and that may be after the `sudo` or the `catch`
//! in which the stream was made.

use super::fold::Fold;
use super::harbour::{Back, Harbour, col};
use super::policies::{Guarded, Names, batches, later};
use super::situations::answers;
use super::world::{Draw, World, acts_of};
use crate::calls::Act;
use crate::hir::{Arm, ContextRef, ExprId, ExprKind, LogicOp, Over, PatKind, StmtId, StmtKind};
use crate::ty::{DefId, Ty, TyKind};

/// `Issue`, which has a policy, and what the queries need beside it.
pub(super) struct Rows {
    g: Guarded,
    beside: Beside,
}

#[derive(Clone, Copy)]
struct Beside {
    /// A table without a policy, whose rows belong to an issue and to a shelf.
    note: DefId,
    /// One without a policy that has many notes.
    shelf: DefId,
    /// One that has the columns of `Issue` and no policy.
    plain: DefId,
    /// `() -> query<{ title: str }>`, over `Issue`.
    titles: DefId,
}

impl Rows {
    pub(super) fn new() -> Rows {
        let mut g = Guarded::new();
        let issue = g.issue;
        let [shelf] = g.w.tables(["Shelf"]);
        let (row, on) = (g.w.row(issue), g.w.row(shelf));
        let columns = [("title", Ty::STR), ("issue", row), ("shelf", on)];
        let note = g.w.table("Note", &columns);
        let notes = [("notes", note, Back::By("shelf"))];
        g.w.has(shelf, &[col("title", Ty::STR)], &notes, &[]);
        let plain = g.w.table("Plain", &[("title", Ty::STR)]);
        let title = title(&mut g.w);
        let ty = g.w.types().query(title);
        let titles = g.w.function("titles", &[], ty, |d| titles_of(d, issue));
        let beside = Beside {
            note,
            shelf,
            plain,
            titles,
        };
        Rows { g, beside }
    }

    /// Whether the policy of `Issue` counts for a function that yields this.
    pub(super) fn count(self, draw: impl FnOnce(&mut Draw<'_>, &Own<'_>) -> ExprId) -> bool {
        self.g.counts(|d, names| draw(d, &self.beside.own(names)))
    }

    /// Whether it counts for `sudo { …; 1 }`.
    pub(super) fn count_in_sudo(
        self,
        draw: impl FnOnce(&mut Draw<'_>, &Own<'_>) -> Vec<StmtId>,
    ) -> bool {
        self.count(|d, own| {
            d.sudo(|d| {
                let stmts = draw(d, own);
                let one = d.int();
                d.block(stmts, Some(one))
            })
        })
    }

    /// Whether what the policy throws leaves `{ … }`.
    pub(super) fn throw(self, draw: impl FnOnce(&mut Draw<'_>, &Own<'_>) -> Vec<StmtId>) -> bool {
        self.g.throws(|d, names| {
            let stmts = draw(d, &self.beside.own(names));
            all_of(d, stmts)
        })
    }
}

impl Beside {
    fn own(self, names: &Names) -> Own<'_> {
        let Beside {
            note,
            shelf,
            plain,
            titles,
        } = self;
        Own {
            names,
            note,
            shelf,
            plain,
            titles,
        }
    }
}

pub(super) struct Own<'n> {
    pub(super) names: &'n Names,
    pub(super) note: DefId,
    pub(super) shelf: DefId,
    pub(super) plain: DefId,
    pub(super) titles: DefId,
}

/// `{ title: str }`.
pub(super) fn title(w: &mut World) -> Ty {
    let name = w.p.name("title");
    let field = crate::ty::Field::required(name, Ty::STR);
    w.types().record(&[field])
}

/// `Table.where(…).{ title }`.
pub(super) fn titles_of(d: &mut Draw<'_>, table: DefId) -> ExprId {
    let all = d.query(table);
    d.titles(all)
}

/// `query.batches(1)`.
pub(super) fn in_batches(d: &mut Draw<'_>, query: ExprId) -> ExprId {
    let TyKind::Query(item) = d.w.p.types().kind(d.ty(query)) else {
        panic!("it is no query");
    };
    let items = d.w.types().list(item);
    let ty = d.w.types().stream(items);
    let one = d.int();
    d.of_value(query, "batches", vec![one], ty)
}

/// What comes out of a stream.
fn item(d: &Draw<'_>, all: ExprId) -> Ty {
    let TyKind::Stream(item) = d.w.p.types().kind(d.ty(all)) else {
        panic!("it is no stream");
    };
    item
}

/// `for x in all { }`.
pub(super) fn read(d: &mut Draw<'_>, all: ExprId) -> ExprId {
    let item = item(d, all);
    d.each_of(Over::Stream(all), item)
}

/// `let s = all; name { for x in s { } }`.
pub(super) fn read_in(d: &mut Draw<'_>, all: ExprId, name: &str) -> Vec<StmtId> {
    let (bound, all) = d.bind("s", all);
    let block = d.lambda(&[], |d, _| {
        let all = d.local(all);
        read(d, all)
    });
    let later = later(d, name);
    let call = d.library(later, Vec::new(), vec![block], Ty::VOID);
    vec![bound, d.stmt(call)]
}

/// `let s = all; for x in s { }`.
pub(super) fn read_here(d: &mut Draw<'_>, all: ExprId) -> Vec<StmtId> {
    let (bound, all) = d.bind("s", all);
    let all = d.local(all);
    let read = read(d, all);
    vec![bound, d.stmt(read)]
}

/// A block of these that yields nothing.
fn all_of(d: &mut Draw<'_>, mut stmts: Vec<StmtId>) -> ExprId {
    let one = d.int();
    stmts.push(d.stmt(one));
    d.block(stmts, None)
}

/// `s.name(…)` of the streams of the library.
fn step(d: &mut Draw<'_>, name: &str, given: Vec<ExprId>) -> ExprId {
    let ty = d.ty(given[0]);
    let item = item(d, given[0]);
    let count = given.len();
    let part = d.w.prelude("streams");
    let step = d.w.entry(part, name, &["T"], |types, own| {
        let all = types.stream(own[0]);
        match name {
            "collect" => (vec![all], types.list(own[0])),
            "take" => (vec![all, Ty::INT], all),
            _ => (vec![all; count], all),
        }
    });
    let ty = match name {
        "collect" => d.w.types().list(item),
        _ => ty,
    };
    d.library(step, vec![item], given, ty)
}

/// Whoever reads it, a stream that is read when the `sudo` may be over is not
/// exempt, though the value of the `sudo` does not have it (§21.5(1)).
#[test]
fn a_stream_of_rows_is_not_exempt_where_it_is_read_later() {
    type Reads = fn(&mut Draw<'_>, &Own<'_>, ExprId) -> Vec<StmtId>;
    let all: [(&str, Reads); 10] = [
        ("after the commit", |d, _, all| {
            read_in(d, all, "after_commit")
        }),
        ("after the response", |d, _, all| {
            read_in(d, all, "after_response")
        }),
        ("under another name", |d, _, all| {
            let (bound, all) = d.bind("t", all);
            let all = d.local(all);
            let mut stmts = vec![bound];
            stmts.extend(read_in(d, all, "after_commit"));
            stmts
        }),
        ("in part", |d, _, all| {
            let one = d.int();
            let all = step(d, "take", vec![all, one]);
            read_in(d, all, "after_commit")
        }),
        ("here, and later as well", |d, _, all| {
            let (bound, all) = d.bind("t", all);
            let again = d.local(all);
            let all = d.local(all);
            let mut stmts = vec![bound];
            stmts.extend(read_here(d, all));
            stmts.extend(read_in(d, again, "after_commit"));
            stmts
        }),
        ("by a function that leaves", |d, _, all| {
            let (bound, all) = d.bind("s", all);
            let block = d.lambda(&[], |d, _| {
                let all = d.local(all);
                read(d, all)
            });
            let (kept, _) = d.bind("f", block);
            vec![bound, kept]
        }),
        ("by a function of the program", |d, own, all| {
            let (bound, all) = d.bind("s", all);
            let block = d.lambda(&[], |d, _| {
                let all = d.local(all);
                let read = read(d, all);
                let read = d.stmt(read);
                let one = d.int();
                d.block(vec![read], Some(one))
            });
            let run = d.call(own.names.own_run, vec![block]);
            vec![bound, d.stmt(run)]
        }),
        // It returns at once and reads on (§16.4(7)).
        ("by a connection", |d, _, all| {
            let (ty, item) = (d.ty(all), item(d, all));
            let part = d.w.prelude("sockets");
            let forward = d.w.entry(part, "forward", &["T"], |types, own| {
                (vec![types.stream(own[0])], Ty::VOID)
            });
            assert_eq!(d.w.types().stream(item), ty);
            let sent = d.library(forward, vec![item], vec![all], Ty::VOID);
            vec![d.stmt(sent)]
        }),
        ("under a name that it gets there", |d, _, all| {
            let (bound, all) = d.bind("s", all);
            let later = later(d, "after_response");
            let block = d.lambda(&[], |d, _| {
                let all = d.local(all);
                let (bound, all) = d.bind("t", all);
                let all = d.local(all);
                let read = read(d, all);
                d.block(vec![bound], Some(read))
            });
            let call = d.library(later, Vec::new(), vec![block], Ty::VOID);
            vec![bound, d.stmt(call)]
        }),
        // Stricter than §21.5(1): it runs when the block ends, and so before the
        // `sudo` is over (§9.6(1)). But every `catch` in the block is over by
        // then (§9.6), and an act says one thing for both (SFI-553).
        ("when the function ends", |d, _, all| {
            let (bound, all) = d.bind("s", all);
            let all = d.local(all);
            let read = read(d, all);
            vec![bound, d.defer(read)]
        }),
    ];
    let is_exempt = |&(_, reads): &(&str, Reads)| {
        !Rows::new().count_in_sudo(|d, own| {
            let (all, _) = batches(d, own.names);
            reads(d, own, all)
        })
    };
    let exempt: Vec<&str> = all
        .iter()
        .filter(|one| is_exempt(one))
        .map(|one| one.0)
        .collect();
    assert_eq!(exempt, [""; 0]);
}

/// The same in a function that the `sudo` calls, which nothing in the `sudo`
/// shows.
#[test]
fn a_function_may_keep_a_stream_of_rows() {
    let of = |is_kept: bool| {
        let mut g = Guarded::new();
        let issue = g.issue;
        let row = g.w.row(issue);
        let reads = g.w.function("reads", &[], Ty::INT, |d| {
            let query = d.query(issue);
            assert_eq!(d.ty(query), d.w.types().query(row));
            let all = in_batches(d, query);
            let stmts = match is_kept {
                true => read_in(d, all, "after_response"),
                false => read_here(d, all),
            };
            let one = d.int();
            d.block(stmts, Some(one))
        });
        g.counts(|d, _| d.sudo(|d| d.call(reads, Vec::new())))
    };
    assert_eq!([of(true), of(false)], [true, false]);
}

/// A function that somebody may keep is one thing, and a block for later in it
/// is another: the `sudo` in the function is over before the block runs.
#[test]
fn a_block_for_later_in_a_function_that_is_kept_comes_later() {
    let counts = Rows::new().count(|d, own| {
        let f = d.lambda(&[], |d, _| {
            d.sudo(|d| {
                let (all, _) = batches(d, own.names);
                let stmts = read_in(d, all, "after_response");
                let one = d.int();
                d.block(stmts, Some(one))
            })
        });
        let (bound, f) = d.bind("f", f);
        let f = d.local(f);
        let call = d.call_value(f, Vec::new());
        d.block(vec![bound], Some(call))
    });
    assert!(counts);
}

/// Between functions nothing is followed: neither the stream that one yields
/// nor the one that it is given is known to be read in time, though these are.
/// That is the strict side.
#[test]
fn a_stream_of_rows_is_not_followed_from_function_to_function() {
    let of = |is_given: bool| {
        let mut g = Guarded::new();
        let issue = g.issue;
        let row = g.w.row(issue);
        let rows = g.w.types().list(row);
        let ty = g.w.types().stream(rows);
        let makes = g.w.function("makes", &[], ty, |d| {
            let query = d.query(issue);
            in_batches(d, query)
        });
        let reads = g.w.function("reads", &[("all", ty)], Ty::VOID, |d| {
            let all = d.param(0);
            let read = read(d, all);
            d.only(read)
        });
        g.counts(|d, _| {
            d.sudo(|d| {
                let read = if is_given {
                    let query = d.query(issue);
                    let all = in_batches(d, query);
                    d.call(reads, vec![all])
                } else {
                    let all = d.call(makes, Vec::new());
                    read(d, all)
                };
                let (read, one) = (d.stmt(read), d.int());
                d.block(vec![read], Some(one))
            })
        })
    };
    assert_eq!([of(true), of(false)], [true, true]);
}

/// It is exempt where it is read before the `sudo` is over, whatever name it
/// has until then, and whoever goes over it for the block.
#[test]
fn a_stream_of_rows_is_exempt_where_it_is_read_at_once() {
    type Reads = fn(&mut Draw<'_>, ExprId) -> Vec<StmtId>;
    let all: [(&str, Reads); 15] = [
        ("in a loop", |d, all| {
            let read = read(d, all);
            vec![d.stmt(read)]
        }),
        ("by its name", read_here),
        ("by its second name", |d, all| {
            let (bound, all) = d.bind("t", all);
            let all = d.local(all);
            let mut stmts = vec![bound];
            stmts.extend(read_here(d, all));
            stmts
        }),
        ("as a list", |d, all| {
            let all = step(d, "collect", vec![all]);
            vec![d.stmt(all)]
        }),
        ("in part, with another one", |d, all| {
            let one = d.int();
            let all = step(d, "take", vec![all, one]);
            let row = item(d, all);
            let part = d.w.prelude("streams");
            let ty = d.w.types().stream(row);
            let empty = d.w.entry(part, "empty", &["T"], |types, own| {
                (Vec::new(), types.stream(own[0]))
            });
            let empty = d.library(empty, vec![row], Vec::new(), ty);
            let both = step(d, "merge", vec![empty, all]);
            read_here(d, both)
        }),
        ("in a block that is over", |d, all| {
            let (bound, all) = d.bind("s", all);
            let transaction = d.w.runner("tx", "transaction");
            let block = d.lambda(&[], |d, _| {
                let all = d.local(all);
                let read = read(d, all);
                let read = d.stmt(read);
                let one = d.int();
                d.block(vec![read], Some(one))
            });
            let run = d.run(transaction, block);
            vec![bound, d.stmt(run)]
        }),
        ("by nobody", |d, all| vec![d.stmt(all)]),
        ("where it is not `null`", |d, all| {
            let all = d.nullable(all);
            let (bound, all) = d.bind("s", all);
            let (own, null) = (d.local(all), d.null());
            let is_there = d.equal(own, null);
            let all = d.local(all);
            let all = d.narrowed(all);
            let read = read(d, all);
            vec![bound, d.stmt(is_there), d.stmt(read)]
        }),
        ("where `null` is not it", |d, all| {
            let all = d.nullable(all);
            let (bound, all) = d.bind("s", all);
            let (null, own) = (d.null(), d.local(all));
            let is_there = d.equal(null, own);
            let all = d.local(all);
            let all = d.narrowed(all);
            let read = read(d, all);
            vec![bound, d.stmt(is_there), d.stmt(read)]
        }),
        ("after something was left for the end", |d, all| {
            let (bound, all) = d.bind("s", all);
            let nothing = d.nothing();
            let deferred = d.defer(nothing);
            let all = d.local(all);
            let read = read(d, all);
            vec![bound, deferred, d.stmt(read)]
        }),
        ("if it is there, or another one", |d, all| {
            let ty = d.ty(all);
            let other = nothing_in(d, ty);
            let all = d.either(all, other);
            read_here(d, all)
        }),
        ("out of an arm", |d, all| {
            let (one, ty) = (d.int(), d.ty(all));
            let all = d.only_arm(one, all, ty);
            read_here(d, all)
        }),
        ("if the other one is not there", |d, all| {
            let ty = d.ty(all);
            let first = nothing_in(d, ty);
            let all = d.either(first, all);
            read_here(d, all)
        }),
        ("out of a branch", |d, all| {
            let ty = d.ty(all);
            let other = nothing_in(d, ty);
            let all = d.one_of(all, other);
            read_here(d, all)
        }),
        ("out of the other branch", |d, all| {
            let ty = d.ty(all);
            let then = nothing_in(d, ty);
            let all = d.one_of(then, all);
            read_here(d, all)
        }),
    ];
    let counts = |&(_, reads): &(&str, Reads)| {
        Rows::new().count_in_sudo(|d, own| {
            let (all, _) = batches(d, own.names);
            reads(d, all)
        })
    };
    let counted: Vec<&str> = all
        .iter()
        .filter(|one| counts(one))
        .map(|one| one.0)
        .collect();
    assert_eq!(counted, [""; 0]);
}

impl Draw<'_> {
    /// `match subject { _ => body }`.
    fn only_arm(&mut self, subject: ExprId, body: ExprId, ty: Ty) -> ExprId {
        let span = self.w.span;
        let pat = self.b.pat(self.ty(subject), span, PatKind::Wildcard);
        let arm = Arm {
            pat,
            guard: None,
            body,
            span,
        };
        let arms = vec![arm];
        self.expr(ty, ExprKind::Match { subject, arms })
    }

    /// `if true { then } else { other }`.
    pub(super) fn one_of(&mut self, then: ExprId, other: ExprId) -> ExprId {
        let (cond, ty) = (self.yes(), self.ty(then));
        let then = self.block(Vec::new(), Some(then));
        let otherwise = Some(self.block(Vec::new(), Some(other)));
        let kind = ExprKind::If {
            cond,
            then,
            otherwise,
        };
        self.expr(ty, kind)
    }

    /// `{ let some = left; some ?? right }`, where `some` may be `null`.
    pub(super) fn either(&mut self, left: ExprId, right: ExprId) -> ExprId {
        let left = self.nullable(left);
        let (bound, left) = self.bind("some", left);
        let left = self.local(left);
        let op = LogicOp::Coalesce;
        let kind = ExprKind::Logic { op, left, right };
        let either = self.expr(self.ty(right), kind);
        self.block(vec![bound], Some(either))
    }
}

/// A stream of this type without items.
pub(super) fn nothing_in(d: &mut Draw<'_>, ty: Ty) -> ExprId {
    let TyKind::Stream(item) = d.w.p.types().kind(ty) else {
        panic!("it is no stream");
    };
    let part = d.w.prelude("streams");
    let empty = d.w.entry(part, "empty", &["T"], |types, own| {
        (Vec::new(), types.stream(own[0]))
    });
    d.library(empty, vec![item], Vec::new(), ty)
}

/// With the rows, everything counts that their statement asks for: also the
/// tables that the type of the query does not show, wherever the body has
/// written them.
#[test]
fn all_of_a_query_is_sent_with_its_batches() {
    type Query = fn(&mut Draw<'_>, &Own<'_>) -> ExprId;
    let all: [(&str, Query); 16] = [
        ("rows", |d, own| d.query(own.names.issue)),
        ("a projection", |d, own| titles_of(d, own.names.issue)),
        ("a part of a projection", |d, own| {
            let all = titles_of(d, own.names.issue);
            let (ty, one) = (d.ty(all), d.int());
            d.of_value(all, "limit", vec![one], ty)
        }),
        ("a relation in a condition", |d, own| {
            let note = d.w.row(own.note);
            let is_it = d.lambda(&[("n", note)], |d, row| {
                let (title, text) = (title_of_issue(d, own, row[0]), d.text());
                d.equal(title, text)
            });
            let all = d.w.types().query(note);
            d.of_table(own.note, "where", vec![is_it], all)
        }),
        ("a relation in a projection", |d, own| {
            let all = d.query(own.note);
            d.projected(all, |d, it| vec![("title", title_of_issue(d, own, it))])
        }),
        ("a name", |d, own| {
            let all = titles_of(d, own.names.issue);
            let (bound, all) = d.bind("q", all);
            let all = d.local(all);
            d.block(vec![bound], Some(all))
        }),
        ("a variable", |d, own| {
            let all = titles_of(d, own.names.issue);
            let (bound, all) = d.variable("q", all);
            let all = d.local(all);
            d.block(vec![bound], Some(all))
        }),
        ("a variable that is changed", |d, own| {
            let plain = titles_of(d, own.plain);
            let (bound, local) = d.variable("q", plain);
            let value = titles_of(d, own.names.issue);
            let span = d.w.span;
            let place = crate::hir::Place {
                root: crate::hir::PlaceRoot::Local(local),
                root_ty: d.ty(value),
                steps: Vec::new(),
                root_span: span,
                span,
            };
            let op = None;
            let set = d.b.stmt(span, StmtKind::Assign { place, op, value });
            let all = d.local(local);
            d.block(vec![bound, set], Some(all))
        }),
        ("a branch", |d, own| {
            let then = titles_of(d, own.plain);
            let other = titles_of(d, own.names.issue);
            d.one_of(then, other)
        }),
        ("an arm", |d, own| {
            let (one, body) = (d.int(), titles_of(d, own.names.issue));
            let ty = d.ty(body);
            d.only_arm(one, body, ty)
        }),
        ("a query that may fail", |d, own| {
            let first = titles_of(d, own.plain);
            let other = titles_of(d, own.names.issue);
            d.rescued(first, other)
        }),
        ("what a function yields", |d, own| {
            d.call(own.titles, Vec::new())
        }),
        ("a name that a block yields", |d, own| {
            let all = titles_of(d, own.names.issue);
            let (bound, all) = d.bind("q", all);
            let transaction = d.w.runner("tx", "transaction");
            let block = d.lambda(&[], |d, _| d.local(all));
            let all = d.run(transaction, block);
            d.block(vec![bound], Some(all))
        }),
        ("what a function yields that is given", |d, own| {
            let transaction = d.w.runner("tx", "transaction");
            let titles = d.function(own.titles);
            d.run(transaction, titles)
        }),
        ("one of two", |d, own| {
            let first = titles_of(d, own.plain);
            let other = titles_of(d, own.names.issue);
            d.either(first, other)
        }),
        ("what a block yields", |d, own| {
            let transaction = d.w.runner("tx", "transaction");
            let block = d.lambda(&[], |d, _| titles_of(d, own.names.issue));
            d.run(transaction, block)
        }),
    ];
    let mut wrong = Vec::new();
    for (name, query) in all {
        let of = |is_later: bool| {
            Rows::new().count_in_sudo(|d, own| {
                let query = query(d, own);
                let all = in_batches(d, query);
                match is_later {
                    true => read_in(d, all, "after_response"),
                    false => read_here(d, all),
                }
            })
        };
        let found = [of(true), of(false)];
        if found != [true, false] {
            wrong.push((name, found));
        }
    }
    assert_eq!(wrong, []);
}

/// `n.issue.title` of a note.
pub(super) fn title_of_issue(d: &mut Draw<'_>, own: &Own<'_>, note: crate::hir::LocalId) -> ExprId {
    let issue = d.w.row(own.names.issue);
    let note = d.local(note);
    let issue = d.relation(note, "issue", issue);
    d.field(issue, "title", Ty::STR)
}

/// What the query is only told is no part of it: how many issues there are is
/// known before the stream is made, and so while the `sudo` lasts.
#[test]
fn a_value_that_a_query_is_given_was_read_at_once() {
    let counts = Rows::new().count_in_sudo(|d, own| {
        let count = d.of_table(own.names.issue, "count", Vec::new(), Ty::INT);
        let (bound, count) = d.bind("n", count);
        let (all, count) = (titles_of(d, own.plain), d.local(count));
        let ty = d.ty(all);
        let all = d.of_value(all, "limit", vec![count], ty);
        let all = in_batches(d, all);
        let mut stmts = vec![bound];
        stmts.extend(read_in(d, all, "after_response"));
        stmts
    });
    assert!(!counts);
}

/// `q?.batches(1)`: what stands before the `?.` is a part of it.
#[test]
fn a_query_that_may_be_missing_is_sent_with_its_batches() {
    let of = |is_later: bool| {
        Rows::new().count_in_sudo(|d, own| {
            let all = titles_of(d, own.names.issue);
            let all = d.nullable(all);
            let all = d.guarded(all, in_batches);
            let (bound, all) = d.bind("all", all);
            let all = d.local(all);
            let all = d.narrowed(all);
            let mut stmts = vec![bound];
            stmts.extend(match is_later {
                true => read_in(d, all, "after_response"),
                false => read_here(d, all),
            });
            stmts
        })
    };
    assert_eq!([of(true), of(false)], [true, false]);
}

/// The body of a test has no policies, and what it leaves for later has
/// (§29.6(2)).
#[test]
fn a_test_reads_a_stream_of_rows_itself() {
    for (is_later, name) in [(false, "at once"), (true, "later")] {
        let mut g = Guarded::new();
        let issue = g.issue;
        let test = g.w.test(|d| {
            let query = d.query(issue);
            let all = in_batches(d, query);
            let stmts = match is_later {
                true => read_in(d, all, "after_response"),
                false => read_here(d, all),
            };
            all_of(d, stmts)
        });
        let made = g.w.finish();
        let calls = made.calls();
        let found = Fold::of(&calls).all_contexts(made.unit(test));
        let counts = found.contains(&ContextRef::Def(g.region));
        assert_eq!(counts, is_later, "{name}");
    }
}

/// What the policy throws comes out of the reader, so a `catch` that is around
/// the maker alone does not take it. One that is around both does (§9.8(3)).
#[test]
fn a_catch_takes_what_a_stream_throws_while_it_lasts() {
    let (mut w, h) = Harbour::new();
    let boats = |d: &mut Draw<'_>| {
        let all = d.query(h.boat);
        in_batches(d, all)
    };
    let rows = w.row(h.boat);
    let rows = w.types().list(rows);
    let given = [("given", w.p.types_mut().stream(rows))];
    let one = |w: &mut World, draw: &dyn Fn(&mut Draw<'_>) -> ExprId| {
        w.function("one", &given, Ty::VOID, |d| {
            let value = draw(d);
            d.only(value)
        })
    };
    // `let s = boats() catch _ => given; for x in s { }`.
    let around_the_maker = one(&mut w, &|d| {
        let (first, other) = (boats(d), d.param(0));
        let all = d.rescued(first, other);
        let stmts = read_here(d, all);
        all_of(d, stmts)
    });
    // `{ let s = boats(); defer for x in s { }; 1 } catch _ => 1`.
    let before_the_end = one(&mut w, &|d| {
        let all = boats(d);
        let (bound, all) = d.bind("s", all);
        let all = d.local(all);
        let read = read(d, all);
        let (deferred, one, other) = (d.defer(read), d.int(), d.int());
        let block = d.block(vec![bound, deferred], Some(one));
        d.rescued(block, other)
    });
    // `{ let s = boats(); for x in s { }; 1 } catch _ => 1`.
    let around_both = one(&mut w, &|d| {
        let all = boats(d);
        let stmts = read_here(d, all);
        let (one, other) = (d.int(), d.int());
        let block = d.block(stmts, Some(one));
        d.rescued(block, other)
    });
    answers(w, &h, |made, answers| {
        let of = |def| answers.errors(made.unit(def)).contains(h.unauthorized);
        let found = [around_the_maker, before_the_end, around_both].map(of);
        assert_eq!(found, [true, true, false]);
    });
}

/// From a row that the program has, one statement follows all relations up to
/// the call. What comes before a name is over by then.
#[test]
fn the_relations_before_a_stream_of_rows_are_read_with_it() {
    let (mut w, h) = Harbour::new();
    let (crate_, boat, remark) = (w.row(h.crate_), w.row(h.boat), w.row(h.remark));
    let crates = w.types().query(crate_);
    let some_boat = w.types().nullable(boat);
    let some_remark = w.types().nullable(remark);
    let some_batches = |d: &mut Draw<'_>, boat| {
        let own = d.relation(boat, "crates", crates);
        in_batches(d, own)
    };
    type Row<'w> = &'w dyn Fn(&mut Draw<'_>, ExprId) -> ExprId;
    let one = |w: &mut World, of, draw: Row<'_>| {
        w.function("one", &[("row", of)], Ty::VOID, |d| {
            let row = d.param(0);
            let all = draw(d, row);
            let stmts = read_in(d, all, "after_response");
            all_of(d, stmts)
        })
    };
    let all = [
        one(&mut w, crate_, &|d, row| {
            let boat = d.relation(row, "boat", boat);
            some_batches(d, boat)
        }),
        one(&mut w, remark, &|d, row| {
            let boat = d.relation(row, "boat", some_boat);
            let all = d.guarded(boat, some_batches);
            let (bound, all) = d.bind("all", all);
            let all = d.local(all);
            let all = d.narrowed(all);
            d.block(vec![bound], Some(all))
        }),
        one(&mut w, some_remark, &|d, row| {
            let boat = d.guarded(row, |d, remark| d.relation(remark, "boat", some_boat));
            let all = d.guarded(boat, some_batches);
            let (bound, all) = d.bind("all", all);
            let all = d.local(all);
            let all = d.narrowed(all);
            d.block(vec![bound], Some(all))
        }),
        one(&mut w, remark, &|d, row| {
            let boat = d.relation(row, "boat", some_boat);
            let boat = d.narrowed(boat);
            some_batches(d, boat)
        }),
        one(&mut w, crate_, &|d, row| {
            let own = d.relation(row, "boat", boat);
            let (bound, own) = d.bind("boat", own);
            let own = d.local(own);
            let all = some_batches(d, own);
            d.block(vec![bound], Some(all))
        }),
    ];
    answers(w, &h, |made, answers| {
        let of = |def| {
            let acts = acts_of(answers.calls, made.unit(def));
            let policies = acts.iter().filter_map(|act| match act {
                Act::Policy { site, is_later, .. } => {
                    let has = |&table: &DefId| {
                        let table = made.program.types.table(table).expect("it is one");
                        table.policies.iter().any(|policy| policy.site == *site)
                    };
                    let table = [h.boat, h.crate_].into_iter().find(has);
                    Some((table.expect("one of these"), *is_later))
                }
                _ => None,
            });
            policies.collect::<std::collections::BTreeSet<_>>()
        };
        let found = all.map(of);
        let expected = |is_later| [(h.boat, is_later), (h.crate_, true)].into();
        assert_eq!(found, [true, true, true, true, false].map(expected));
    });
}
