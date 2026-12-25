//! Where a `sudo` switches policies off, and which part of a unit an act adds
//! a policy to (§21.5). The policy of `Issue` reads the context `region`: that
//! a unit can read it says that the policy counts.

use super::errors::Errors;
use super::fold::Fold;
use super::harbour::{Back, col};
use super::world::{Draw, World, acts_of};
use crate::calls::{Act, Calls, Doer, Place, Unit};
use crate::hir::{ContextRef, ExprId, Over, WalkEvent};
use crate::ty::{DeclKind, DefId, PolicyAction, SiteId, Ty};
use ryo_sig::{Effect, Effects};

/// A program with one table that has a policy.
pub(super) struct Guarded {
    pub(super) w: World,
    pub(super) region: DefId,
    /// The error that `region` throws.
    pub(super) elsewhere: DefId,
    pub(super) issue: DefId,
    pub(super) policy: SiteId,
    /// `() -> int`, which counts the issues.
    pub(super) load: DefId,
}

/// That a function may have built a query which is read later says nothing of
/// when it runs: another act of the node does, and only one. A lambda needs no
/// act for it, since what it does is marked in it.
fn nothing_is_kept_alone(calls: &Calls<'_>) {
    let program = calls.program();
    for id in program.bodies().ids() {
        for event in program.body(id).walk() {
            let WalkEvent::Enter(node) = event else {
                continue;
            };
            let acts = calls.acts(id, node);
            let (mut runs, mut kept) = (Vec::new(), Vec::new());
            for act in acts {
                match act {
                    Act::Given {
                        place: Place::Kept,
                        what,
                    } => kept.push(what),
                    Act::Given {
                        place: Place::AfterCommit | Place::AfterResponse,
                        ..
                    } => {}
                    Act::Runs(what) | Act::Given { what, .. } => {
                        assert!(!runs.contains(&what), "{acts:?}");
                        runs.push(what);
                    }
                    _ => {}
                }
            }
            let is_lambda = |what: &&Doer<'_>| matches!(what, Doer::Unit(Unit::Lambda(..)));
            assert!(!kept.iter().any(is_lambda), "{acts:?}");
            assert!(kept.iter().all(|what| runs.contains(what)), "{acts:?}");
        }
    }
}

impl Guarded {
    pub(super) fn new() -> Guarded {
        let mut w = World::new();
        let elsewhere = w.declare(DeclKind::Error, "Elsewhere", &[]);
        w.fill(elsewhere, &[]);
        let region = w.context("region", Ty::STR, |d| {
            let error = d.error(elsewhere, Vec::new(), Vec::new());
            let (is_there, throw, text) = (d.yes(), d.throw(error), d.text());
            d.choose(is_there, throw, text)
        });
        let (issue, policy) = w.table_with("Issue", &[("title", Ty::STR)], true);
        let policy = policy.expect("it has a policy");
        w.policy(issue, policy, |d, it| {
            let title = d.field(it, "title", Ty::STR);
            let region = d.context(region);
            d.equal(title, region)
        });
        let load = w.function("load", &[], Ty::INT, |d| d.count(issue));
        Guarded {
            w,
            region,
            elsewhere,
            issue,
            policy,
            load,
        }
    }

    /// Whether the policy counts for a function that yields this.
    pub(super) fn counts(self, draw: impl FnOnce(&mut Draw<'_>, &Names) -> ExprId) -> bool {
        let region = ContextRef::Def(self.region);
        self.asked(draw, |calls, unit| {
            Fold::of(calls).all_contexts(unit).contains(&region)
        })
    }

    /// Whether what the policy throws leaves such a function.
    pub(super) fn throws(self, draw: impl FnOnce(&mut Draw<'_>, &Names) -> ExprId) -> bool {
        let (elsewhere, any) = (self.elsewhere, self.w.any_error);
        self.asked(draw, |calls, unit| {
            Errors::of(calls, any).answer(unit).contains(elsewhere)
        })
    }

    fn asked(
        mut self,
        draw: impl FnOnce(&mut Draw<'_>, &Names) -> ExprId,
        ask: impl FnOnce(&Calls<'_>, Unit) -> bool,
    ) -> bool {
        let names = Names::of(&mut self);
        let def = self.w.define("it_is_this");
        self.w.signature(def, &[], &[], Ty::VOID);
        let owner = crate::hir::BodyOwner::Def(def);
        let kind = crate::hir::BodyKind::Function;
        self.w.body(owner, kind, &[], Ty::VOID, |d| {
            let value = draw(d, &names);
            d.only(value)
        });
        let made = self.w.finish();
        let calls = made.calls();
        nothing_is_kept_alone(&calls);
        ask(&calls, made.unit(def))
    }
}

/// What the programs below name.
pub(super) struct Names {
    pub(super) issue: DefId,
    pub(super) load: DefId,
    /// `(int) -> int`, which counts the issues.
    load_one: DefId,
    /// `(Issue) -> bool`, which does nothing.
    open: DefId,
    /// `() -> query<Issue>`.
    open_issues: DefId,
    /// `(() -> int) -> void`, of the program.
    pub(super) own_run: DefId,
}

impl Names {
    fn of(g: &mut Guarded) -> Names {
        let issue = g.issue;
        let row = g.w.row(issue);
        let query = g.w.types().query(row);
        let thunk = g.w.thunk(Ty::INT);
        let int = ("n", Ty::INT);
        Names {
            issue,
            load: g.load,
            load_one: g
                .w
                .function("load_one", &[int], Ty::INT, |d| d.count(issue)),
            open: g.w.function("open", &[("row", row)], Ty::BOOL, |d| d.yes()),
            open_issues: g.w.function("open_issues", &[], query, |d| d.query(issue)),
            own_run: g
                .w
                .function("own_run", &[("f", thunk)], Ty::VOID, |d| d.nothing()),
        }
    }
}

/// `Table.batches(1)`, and the type of what comes out of it at a time.
pub(super) fn batches(d: &mut Draw<'_>, names: &Names) -> (ExprId, Ty) {
    let row = d.w.row(names.issue);
    let rows = d.w.types().list(row);
    let ty = d.w.types().stream(rows);
    let one = d.int();
    (d.of_table(names.issue, "batches", vec![one], ty), rows)
}

/// `text(value)`: an answer that has the value in it.
fn answer(d: &mut Draw<'_>, value: ExprId) -> ExprId {
    let part = d.w.prelude("web_response");
    let response = d.w.response;
    let response = d.w.types().declared(response, &[]);
    let text =
        d.w.entry(part, "text", &["T"], |_, own| (vec![own[0]], response));
    let ty = d.ty(value);
    d.library(text, vec![ty], vec![value], response)
}

/// `Table.where(open).count()`.
fn count_open(d: &mut Draw<'_>, names: &Names) -> ExprId {
    let row = d.w.row(names.issue);
    let query = d.w.types().query(row);
    let open = d.function(names.open);
    let query = d.of_table(names.issue, "where", vec![open], query);
    d.of_value(query, "count", Vec::new(), Ty::INT)
}

#[test]
fn a_policy_counts_without_sudo() {
    assert!(Guarded::new().counts(|d, names| d.call(names.load, Vec::new())));
    assert!(Guarded::new().counts(count_open));
    assert!(Guarded::new().counts(|d, names| {
        let load = d.function(names.load_one);
        d.mapped(load)
    }));
}

/// What is over when the `sudo` is, by its name or not (§21.5(1)).
#[test]
fn sudo_switches_off_what_runs_in_it() {
    assert!(!Guarded::new().counts(|d, names| d.sudo(|d| d.count(names.issue))));
    assert!(!Guarded::new().counts(|d, names| d.sudo(|d| d.call(names.load, Vec::new()))));
    assert!(!Guarded::new().counts(|d, names| {
        let sudo = d.w.runner("sudo", "sudo");
        let load = d.function(names.load);
        d.run(sudo, load)
    }));
    assert!(!Guarded::new().counts(|d, names| {
        d.sudo(|d| {
            let load = d.function(names.load_one);
            d.mapped(load)
        })
    }));
    assert!(!Guarded::new().counts(|d, names| {
        d.sudo(|d| {
            let one = [("n", Ty::INT)];
            let block = d.lambda(&one, |d, _| d.count(names.issue));
            d.mapped(block)
        })
    }));
    assert!(!Guarded::new().counts(|d, names| d.sudo(|d| count_open(d, names))));
    // A stream that is read to its end in the block.
    assert!(!Guarded::new().counts(|d, names| {
        d.sudo(|d| {
            let (all, rows) = batches(d, names);
            d.each_of(Over::Stream(all), rows)
        })
    }));
}

/// What a function value does inside a `sudo` is done inside it. The list is
/// made by whoever calls the function, for which the policy counts.
#[test]
fn sudo_switches_off_what_a_function_value_does() {
    let mut g = Guarded::new();
    let load = g.load;
    let thunk = g.w.thunk(Ty::INT);
    let all = g.w.types().list(thunk);
    let inside = g.w.function("inside", &[("hs", all)], Ty::INT, |d| {
        d.sudo(|d| {
            let all = d.param(0);
            let first = d.first(all);
            d.call_value(first, Vec::new())
        })
    });
    let around = g.w.function("around", &[], Ty::INT, |d| {
        let load = d.function(load);
        let all = d.list(vec![load]);
        d.call(inside, vec![all])
    });
    let made = g.w.finish();
    let calls = made.calls();
    let fold = Fold::of(&calls);
    let region = ContextRef::Def(g.region);
    assert!(!fold.all_contexts(made.unit(inside)).contains(&region));
    assert!(fold.all_contexts(made.unit(around)).contains(&region));
}

/// What leaves a `sudo`, or may (§21.5(1)).
#[test]
fn what_leaves_a_sudo_is_not_exempt() {
    assert!(Guarded::new().counts(|d, names| {
        d.sudo(|d| {
            let load = d.function(names.load);
            d.list(vec![load])
        })
    }));
    assert!(Guarded::new().counts(|d, names| {
        d.sudo(|d| {
            let load = d.function(names.load);
            d.call(names.own_run, vec![load])
        })
    }));
    assert!(Guarded::new().counts(|d, names| {
        d.sudo(|d| {
            let block = d.lambda(&[], |d, _| d.count(names.issue));
            d.call(names.own_run, vec![block])
        })
    }));
    // The query is built inside and sent outside.
    assert!(Guarded::new().counts(|d, names| {
        let sudo = d.w.runner("sudo", "sudo");
        let open = d.function(names.open_issues);
        let query = d.run(sudo, open);
        d.of_value(query, "count", Vec::new(), Ty::INT)
    }));
    assert!(Guarded::new().counts(|d, names| {
        let query = d.sudo(|d| {
            let query = d.query(names.issue);
            d.titles(query)
        });
        d.of_value(query, "count", Vec::new(), Ty::INT)
    }));
    assert!(Guarded::new().counts(|d, names| {
        let block = d.sudo(|d| {
            let query = d.query(names.issue);
            let (bound, query) = d.bind("q", query);
            let later = d.lambda(&[], |d, _| {
                let query = d.local(query);
                d.of_value(query, "count", Vec::new(), Ty::INT)
            });
            d.block(vec![bound], Some(later))
        });
        d.call_value(block, Vec::new())
    }));
    // Each batch of a stream needs another statement, and whoever has the
    // stream decides when (§18.7).
    assert!(Guarded::new().counts(|d, names| {
        let mut of = Ty::VOID;
        let all = d.sudo(|d| {
            let (all, rows) = batches(d, names);
            of = rows;
            all
        });
        d.each_of(Over::Stream(all), of)
    }));
    // The server reads the one that is in an answer (§13.2).
    assert!(Guarded::new().counts(|d, names| {
        d.sudo(|d| {
            let (all, _) = batches(d, names);
            answer(d, all)
        })
    }));
}

/// What a stream yields is made when somebody reads it, and the type of the
/// `sudo` does not say that there was one. So its producer is never exempt.
#[test]
fn a_producer_in_a_sudo_is_not_exempt() {
    let of = |is_step: bool| {
        Guarded::new().counts(|d, names| {
            let ints = d.w.types().stream(Ty::INT);
            let make = d.w.prelude("stream");
            let make = d.w.entry(make, "stream", &[], |types, _| {
                (vec![types.function(&[], Ty::INT)], ints)
            });
            let map = d.w.prelude("streams");
            let map = d.w.entry(map, "map", &[], |types, _| {
                (vec![ints, types.function(&[Ty::INT], Ty::INT)], ints)
            });
            d.sudo(|d| {
                let block = d.lambda(&[], |d, _| match is_step {
                    true => d.int(),
                    false => d.count(names.issue),
                });
                let mut all = d.library(make, Vec::new(), vec![block], ints);
                if is_step {
                    let one = [("n", Ty::INT)];
                    let step = d.lambda(&one, |d, _| d.count(names.issue));
                    all = d.library(map, Vec::new(), vec![all, step], ints);
                }
                let (bound, _) = d.bind("all", all);
                let one = d.int();
                d.block(vec![bound], Some(one))
            })
        })
    };
    assert_eq!([of(false), of(true)], [true, true]);
}

/// Which policies each operation meets, and which of them refuse with an error
/// where others only hide the row (§21.2).
#[test]
fn each_operation_meets_its_own_policies() {
    use PolicyAction::{Create, Read, Write};
    let mut w = World::new();
    let [note] = w.tables(["Note"]);
    let actions = [Read, Write, Create];
    let sites = w
        .has(note, &[col("title", Ty::STR)], &[], &actions)
        .policies;
    for &site in &sites {
        w.policy(note, site, |d, it| {
            let title = d.field(it, "title", Ty::STR);
            let text = d.text();
            d.equal(title, text)
        });
    }
    let row = w.row(note);
    let query = w.types().query(row);
    let new = |d: &mut Draw<'_>| {
        let title = d.text();
        d.record(&[("title", title)])
    };
    let own = [("row", row), ("query", query)];
    let mut one = |draw: &dyn Fn(&mut Draw<'_>) -> ExprId| {
        w.function("one", &own, Ty::VOID, |d| {
            let done = draw(d);
            d.only(done)
        })
    };
    let changes = |subject: usize, name: &'static str| {
        move |d: &mut Draw<'_>| {
            let to = d.param(subject);
            let args = if name == "update" {
                vec![new(d)]
            } else {
                Vec::new()
            };
            let ty = if subject == 0 { row } else { Ty::INT };
            d.of_value(
                to,
                name,
                args,
                if name == "delete" && subject == 0 {
                    Ty::VOID
                } else {
                    ty
                },
            )
        }
    };
    let hides = vec![(Read, false)];
    let refuses = vec![(Read, false), (Write, true)];
    let all = [
        (one(&|d| d.count(note)), hides),
        (
            one(&|d| {
                let new = new(d);
                d.of_table(note, "insert", vec![new], row)
            }),
            vec![(Create, true)],
        ),
        (
            one(&|d| {
                let new = new(d);
                let new = d.list(vec![new]);
                d.of_table(note, "insert_many", vec![new], Ty::INT)
            }),
            vec![(Create, true)],
        ),
        (
            one(&|d| {
                let new = new(d);
                let key = d.lambda(&[("n", row)], |d, own| {
                    let row = d.local(own[0]);
                    d.field(row, "title", Ty::STR)
                });
                d.of_table(note, "upsert", vec![new, key], row)
            }),
            vec![(Read, false), (Write, true), (Create, true)],
        ),
        (one(&changes(0, "update")), refuses.clone()),
        (one(&changes(0, "delete")), refuses.clone()),
        (one(&changes(1, "update")), refuses),
        (
            one(&changes(1, "delete")),
            vec![(Read, false), (Write, false)],
        ),
    ];
    let made = w.finish();
    let calls = made.calls();
    for (n, (def, expected)) in all.into_iter().enumerate() {
        let acts = acts_of(&calls, made.unit(def)).into_iter();
        let found = acts.filter_map(|act| match act {
            Act::Policy { site, refuses, .. } => {
                let own = sites.iter().position(|&own| own == site);
                Some((actions[own.expect("it is one of these")], refuses))
            }
            _ => None,
        });
        assert_eq!(found.collect::<Vec<_>>(), expected, "number {n}");
    }
}

/// A projection of a row at hand sends the queries in it, which meet the policy
/// of their table. A relation over a third table reads that one too, and meets
/// its policy (§18.6).
#[test]
fn a_projection_of_a_row_at_hand_meets_the_policies() {
    let mut w = World::new();
    let [post, tag, link] = w.tables(["Post", "Tag", "Link"]);
    let (post_row, tag_row) = (w.row(post), w.row(tag));
    let title = [col("title", Ty::STR)];
    let many = [("tags", tag, Back::Over(link, "post", "tag"))];
    w.has(post, &title, &many, &[]);
    let read = [PolicyAction::Read];
    let mut sites = w.has(tag, &title, &[], &read).policies;
    let ends = [col("post", post_row), col("tag", tag_row)];
    sites.extend(w.has(link, &ends, &[], &read).policies);
    w.policy(tag, sites[0], |d, it| {
        let title = d.field(it, "title", Ty::STR);
        let text = d.text();
        d.equal(title, text)
    });
    let of_tag = w.types().id(tag_row);
    w.policy(link, sites[1], |d, it| {
        let again = d.again(it);
        let left = d.field(it, "tag", of_tag);
        let right = d.field(again, "tag", of_tag);
        d.equal(left, right)
    });
    let tags = w.types().query(tag_row);
    let follows = w.function("follows", &[("post", post_row)], tags, |d| {
        let post = d.param(0);
        d.relation(post, "tags", tags)
    });
    let given = [("post", post_row), ("tags", tags)];
    let projects = w.function("projects", &given, Ty::VOID, |d| {
        let (post, tags) = (d.param(0), d.param(1));
        let made = d.projected(post, |_, _| vec![("tags", tags)]);
        let made = d.stmt(made);
        d.block(vec![made], None)
    });
    let made = w.finish();
    let calls = made.calls();
    let policy = |n: usize| Act::Policy {
        site: sites[n],
        refuses: false,
        is_later: false,
    };
    let acts = acts_of(&calls, made.unit(follows));
    let expected = [Act::Reads(tag), policy(0), Act::Reads(link), policy(1)];
    assert_eq!(acts, expected);
    // What it is given was read where it was built.
    let effects = Effects::NONE.with(Effect::DbRead);
    let expected = [
        policy(0),
        Act::Does {
            effects,
            waits: true,
        },
    ];
    assert_eq!(acts_of(&calls, made.unit(projects)), expected);
}

/// A query over rows shows its table where it runs: at a terminal and at a
/// loop. The table itself was read where the query was built.
#[test]
fn a_query_meets_the_policy_where_it_runs() {
    let mut g = Guarded::new();
    let row = g.w.row(g.issue);
    let query = g.w.types().query(row);
    let own = [("q", query)];
    let counted = g.w.function("counted", &own, Ty::INT, |d| {
        let query = d.param(0);
        d.of_value(query, "count", Vec::new(), Ty::INT)
    });
    let looped = g.w.function("looped", &own, Ty::VOID, |d| {
        let query = d.param(0);
        d.each_of(Over::Query(query), row)
    });
    let narrowed = g.w.function("narrowed", &own, query, |d| {
        let query = d.param(0);
        let ty = d.ty(query);
        let one = d.int();
        d.of_value(query, "limit", vec![one], ty)
    });
    let made = g.w.finish();
    let calls = made.calls();
    let policy = Act::Policy {
        site: g.policy,
        refuses: false,
        is_later: false,
    };
    for (def, runs) in [(counted, true), (looped, true), (narrowed, false)] {
        let acts = acts_of(&calls, made.unit(def));
        assert_eq!(acts.contains(&policy), runs, "{acts:?}");
        assert!(!acts.contains(&Act::Reads(g.issue)), "{acts:?}");
    }
}

/// A key from outside is looked up where a policy says who may see the row,
/// which is a statement (§12.4(9)). It is no other one that the route waits for.
#[test]
fn a_key_from_outside_is_looked_up() {
    let mut g = Guarded::new();
    let row = g.w.row(g.issue);
    let key = g.w.types().id(row);
    let free = g.w.table("Free", &[("title", Ty::STR)]);
    let free = g.w.row(free);
    let free = g.w.types().id(free);
    let [guarded, free] = [key, free].map(|key| {
        let route = g.w.define_without_name_here();
        let params = [("key", key, None)];
        g.w.route_header(route, crate::hir::Verb::Post, &params, Vec::new(), None);
        g.w.route_body(route, &[("key", key)]);
        route
    });
    let made = g.w.finish();
    let calls = made.calls();
    let fold = Fold::of(&calls);
    let answer = fold.answer(made.unit(guarded));
    assert_eq!(answer.effects, Effects::NONE.with(Effect::DbRead));
    assert_eq!(answer.read, [g.issue].into());
    assert_eq!(answer.policy_contexts, [ContextRef::Def(g.region)].into());
    assert_eq!(fold.answer(made.unit(free)), super::fold::Answer::default());
}

/// The name of a function in a statement is a part of it, as a lambda there
/// is: it is given to the statement and named nowhere else.
#[test]
fn a_name_in_a_statement_is_a_part_of_it() {
    let mut g = Guarded::new();
    let names = Names::of(&mut g);
    let def = g.w.function("f", &[], Ty::INT, |d| count_open(d, &names));
    let made = g.w.finish();
    let calls = made.calls();
    let acts = acts_of(&calls, made.unit(def));
    let what = Doer::Unit(made.unit(names.open));
    let place = Place::Statement;
    assert!(
        acts.contains(&Act::Given {
            place,
            what: what.clone()
        }),
        "{acts:?}"
    );
    assert!(!acts.contains(&Act::Names(what)), "{acts:?}");
}

/// If something that is sent later may come out of a `sudo`, its block counts as
/// if outside: a query, a stream, or an answer, which may have a stream in it.
#[test]
fn a_sudo_over_a_query_hands_its_block_on() {
    let mut g = Guarded::new();
    let names = Names::of(&mut g);
    let row = g.w.row(g.issue);
    let query = g.w.types().query(row);
    let held = g.w.record("Held", &[("q", query)]);
    let lists = g.w.types().list(held);
    let made_list = g.w.function("lists", &[], lists, |d| {
        let query = d.call(names.open_issues, Vec::new());
        let field = d.w.name("q");
        let entries = vec![crate::hir::RecordEntry::Field {
            name: field,
            value: query,
        }];
        let defaults = Vec::new();
        let one = d.expr(held, crate::hir::ExprKind::Record { entries, defaults });
        d.list(vec![one])
    });
    let ints = g.w.types().stream(Ty::INT);
    let stream = g.w.function("stream", &[], ints, |d| {
        let part = d.w.prelude("streams");
        let empty = d.w.entry(part, "empty", &[], |_, _| (Vec::new(), ints));
        d.library(empty, Vec::new(), Vec::new(), ints)
    });
    let response = g.w.response;
    let response = g.w.types().declared(response, &[]);
    let maybe = g.w.types().nullable(response);
    let answered = g.w.function("answered", &[], maybe, |d| {
        let text = d.text();
        let answer = answer(d, text);
        d.nullable(answer)
    });
    let of = |w: &mut World, name: &str, block: DefId, ty: Ty| {
        w.function(name, &[], ty, |d| {
            let sudo = d.w.runner("sudo", "sudo");
            let block = d.function(block);
            d.run(sudo, block)
        })
    };
    let all = [
        (
            of(&mut g.w, "a", names.load, Ty::INT),
            names.load,
            Place::Sudo,
        ),
        (
            of(&mut g.w, "b", names.open_issues, query),
            names.open_issues,
            Place::Handed,
        ),
        (
            of(&mut g.w, "c", made_list, lists),
            made_list,
            Place::Handed,
        ),
        (of(&mut g.w, "d", stream, ints), stream, Place::Handed),
        (of(&mut g.w, "e", answered, maybe), answered, Place::Handed),
    ];
    let made = g.w.finish();
    let calls = made.calls();
    for (def, block, place) in all {
        let acts = acts_of(&calls, made.unit(def));
        let what = Doer::Unit(made.unit(block));
        assert!(
            acts.contains(&Act::Given { place, what }),
            "{place:?}: {acts:?}"
        );
    }
}

/// The condition of a policy meets no policy itself. The contexts that it reads
/// count with all that they do (§21.1, §10.5(1)).
#[test]
fn a_policy_brings_what_its_contexts_do_and_no_other_policy() {
    let mut g = Guarded::new();
    let (region, issue) = (g.region, g.issue);
    // `Issue` has a policy, and `org` runs into it.
    let org = g.w.context("org", Ty::INT, |d| d.count(issue));
    let row = g.w.row(issue);
    let (note, policy) = g.w.table_with("Note", &[("issue", row)], true);
    let policy = policy.expect("it has a policy");
    let title = |d: &mut Draw<'_>, it: ExprId| {
        let name = d.w.p.name("issue");
        let issue = d.expr(row, crate::hir::ExprKind::Relation { subject: it, name });
        d.field(issue, "title", Ty::STR)
    };
    g.w.policy(note, policy, |d, it| {
        let title = title(d, it);
        let text = d.text();
        let left = d.equal(title, text);
        let (org, one) = (d.context(org), d.int());
        let right = d.equal(org, one);
        let op = crate::hir::LogicOp::And;
        d.expr(Ty::BOOL, crate::hir::ExprKind::Logic { op, left, right })
    });
    let f = g.w.function("f", &[], Ty::INT, |d| d.count(note));
    let made = g.w.finish();
    let calls = made.calls();
    let own = Unit::Body(made.site(policy));
    let acts = acts_of(&calls, own);
    assert!(
        !acts.iter().any(|act| matches!(act, Act::Policy { .. })),
        "{acts:?}"
    );
    assert!(acts.contains(&Act::Reads(issue)), "{acts:?}");
    assert!(
        acts.contains(&Act::Runs(Doer::Unit(made.unit(org)))),
        "{acts:?}"
    );
    assert!(!calls.policies_are_off(made.site(policy), None));
    // `region` is read by the statement in `org`.
    let answer = Fold::of(&calls).answer(made.unit(f));
    let all = [ContextRef::Def(region), ContextRef::Def(org)];
    assert_eq!(answer.policy_contexts, all.into());
    assert!(answer.contexts.is_empty());
}

/// A block that runs later, inside a `sudo` and in a test (§21.5(1), §29.6(2)).
#[test]
fn a_block_that_runs_later_has_policies_on() {
    for name in ["after_commit", "after_response"] {
        let g = Guarded::new();
        assert!(g.counts(|d, names| {
            let later = later(d, name);
            let block = d.lambda(&[], |d, _| {
                let count = d.count(names.issue);
                d.only(count)
            });
            d.sudo(|d| d.library(later, Vec::new(), vec![block], Ty::VOID))
        }));
    }
    let mut g = Guarded::new();
    let issue = g.issue;
    let test = g.w.test(|d| {
        let later = later(d, "after_commit");
        let block = d.lambda(&[], |d, _| {
            let count = d.count(issue);
            d.only(count)
        });
        let first = d.library(later, Vec::new(), vec![block], Ty::VOID);
        let one = [("n", Ty::INT)];
        let block = d.lambda(&one, |d, _| d.count(issue));
        let second = d.mapped(block);
        d.all(vec![first, second])
    });
    let made = g.w.finish();
    let calls = made.calls();
    let body = made.body(test);
    let off = |lambda| calls.policies_are_off(body, lambda);
    let lambda = |n| Some(crate::ty::Id::new(n));
    assert_eq!(
        [off(None), off(lambda(0)), off(lambda(1))],
        [true, false, true]
    );
}

pub(super) fn later(d: &mut Draw<'_>, name: &str) -> crate::ty::EntryRef {
    let part = d.w.prelude("held");
    d.w.entry(part, name, &[], |types, _| {
        (vec![types.function(&[], Ty::VOID)], Ty::VOID)
    })
}
