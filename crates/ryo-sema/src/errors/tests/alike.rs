//! Streams that somebody reads with another type than the one that they were made
//! with. On its way a stream may lose the refinements of its items (§5.11, row 6), so
//! who has a `stream<str>` may have one that was made as a `stream<str(1..9)>`.
//!
//! Which types can become which is not written down here. The verifier is asked.

use super::refusals::{Cases, and_one, check, kind, world};
use super::rules::agree;
use super::world::{Draw, Has, World, col, positional};
use crate::errors::Refusals;
use crate::hir::{
    ArgParam, ArgValue, BodyOwner, Callee, Conversion, ExprId, ExprKind, HirError, NameRef,
};
use crate::ty::{Condition, DeclKind, DefId, Field, ParamForm, Ty};
use rustc_hash::FxHashSet;

/// `str(1..high)`.
fn text(w: &mut World, high: i64) -> Ty {
    w.types().refined(Ty::STR, &[count(high)])
}

fn count(high: i64) -> Condition {
    Condition::Count {
        low: Some(1),
        high: Some(high),
        inclusive: true,
    }
}

/// `{ name: ty, … }`.
fn record(w: &mut World, fields: &[(&str, Ty)]) -> Ty {
    let fields: Vec<Field> = fields.iter().map(|&(name, ty)| w.field(name, ty)).collect();
    w.types().record(&fields)
}

/// Records with these names, each of which has the next one or `null`, and the last one
/// the first. Each has a name of the type at its place, which is declared before the next
/// record in some and after it in others. The first of them comes back.
fn ring(w: &mut World, names: &[&str], texts: &[Ty]) -> Ty {
    let own: Vec<(DefId, Ty)> = names
        .iter()
        .map(|name| {
            let def = w.define(name);
            w.types().declare(def, DeclKind::Record, name, &[]);
            (def, w.types().declared(def, &[]))
        })
        .collect();
    for (n, &text) in texts.iter().enumerate() {
        let (_, next) = own[(n + 1) % own.len()];
        let next = w.types().nullable(next);
        let mut fields = [w.field("name", text), w.field("next", next)];
        if names[n].len().is_multiple_of(2) {
            fields.reverse();
        }
        w.fill_record(own[n].0, &fields);
    }
    own[0].1
}

/// `type Name = { name: text, next: Name? }`, which is a name for a type and, since it
/// reaches itself, a type of its own as well.
fn alias_ring(w: &mut World, name: &str, text: Ty) -> Ty {
    w.alias_to_itself(name, |w, own| {
        let next = w.types().nullable(own);
        vec![w.field("name", text), w.field("next", next)]
    })
}

/// A stream with items of this type, which throws this when somebody reads it.
fn throwing(d: &mut Draw<'_>, item: Ty, error: DefId) -> ExprId {
    let sink = d.w.lib_ty("Sink", &[item]);
    let block = d.lambda(&[("out", sink)], |d, _| d.throws(error));
    d.stream_with(item, block)
}

// ── Which types ────────────────────────────────────────────────────────────

/// Types of items, no two of which are the same. Row 6 leads from some of them to
/// others, and between the rest there is something that it does not reach.
fn items(w: &mut World) -> Vec<(&'static str, Ty)> {
    let (short, long) = (text(w, 9), text(w, 99));
    let mut all = vec![
        ("text", Ty::STR),
        ("short", short),
        ("long", long),
        ("number", Ty::INT),
    ];
    let types = w.types();
    let (texts, shorts) = (types.list(Ty::STR), types.list(short));
    all.extend([
        ("texts", texts),
        ("shorts", shorts),
        ("few_shorts", types.refined(shorts, &[count(3)])),
        ("few_texts", types.refined(texts, &[count(3)])),
        ("numbers", types.list(Ty::INT)),
        ("text_or_null", types.nullable(Ty::STR)),
        ("short_or_null", types.nullable(short)),
        ("map", types.map(Ty::STR, Ty::STR)),
        ("map_by_short", types.map(short, Ty::STR)),
        ("map_to_short", types.map(Ty::STR, short)),
        ("map_by_number", types.map(Ty::INT, Ty::STR)),
        ("map_to_number", types.map(Ty::STR, Ty::INT)),
        ("stream", types.stream(Ty::STR)),
        ("stream_of_shorts", types.stream(short)),
        ("query", types.query(Ty::STR)),
        ("query_of_shorts", types.query(short)),
        ("takes_text", types.function(&[Ty::STR], Ty::INT)),
        ("takes_short", types.function(&[short], Ty::INT)),
        ("gives_text", types.function(&[], Ty::STR)),
        ("gives_short", types.function(&[], short)),
    ]);
    // An opaque type of the library can be written through.
    all.extend([
        ("sink", w.lib_ty("Sink", &[Ty::STR])),
        ("sink_of_shorts", w.lib_ty("Sink", &[short])),
    ]);
    // Records are known by their fields, in any order, and errors and rows by their names.
    let name = w.field("name", Ty::STR);
    let named = w.field("name", short);
    let optional = Field::optional(name.name, Ty::STR);
    let table = w.table("Shelf", &[col("name", Ty::STR)], Has::default());
    let row_fields: Vec<Field> =
        w.p.types()
            .fields(table.row)
            .expect("a row has them")
            .to_vec();
    all.extend([
        ("record", w.record("Plain", &[name])),
        ("record_of_short", w.record("Named", &[named])),
        ("with_a_line", w.record_with_line("Lined", &[named])),
        ("optional", w.types().record(&[optional])),
        ("other_name", record(w, &[("title", Ty::STR)])),
        ("other_type", record(w, &[("name", Ty::INT)])),
        ("two", record(w, &[("name", Ty::STR), ("n", Ty::INT)])),
        ("turned", record(w, &[("n", Ty::INT), ("name", short)])),
        ("crossed", record(w, &[("n", Ty::STR), ("name", Ty::INT)])),
        ("row", table.row),
        ("like_a_row", w.types().record(&row_fields)),
    ]);
    let error = w.error_with("Wrong", &[name]);
    let row_id = w.types().id(table.row);
    all.extend([
        ("error", w.types().declared(error, &[])),
        ("id", row_id),
        ("empty", w.record("Empty", &[])),
    ]);
    // Those that reach themselves, in one step or in more.
    let (chain, shorts) = (
        ring(w, &["Chain"], &[Ty::STR]),
        ring(w, &["Shorts"], &[short]),
    );
    all.extend([
        ("chain", chain),
        ("chain_of_shorts", shorts),
        ("chains", w.types().list(chain)),
        ("chains_of_shorts", w.types().list(shorts)),
        ("ring", ring(w, &["One", "Other"], &[Ty::STR, short])),
        ("ring_of_numbers", ring(w, &["N", "M"], &[Ty::STR, Ty::INT])),
        ("alias", alias_ring(w, "Alias", Ty::STR)),
        ("alias_of_shorts", alias_ring(w, "ShortAlias", short)),
        ("alias_of_numbers", alias_ring(w, "NumberAlias", Ty::INT)),
    ]);
    let chain = ring(w, &["Below"], &[short]);
    let below = w.types().nullable(chain);
    all.push(("above", record(w, &[("next", below), ("name", Ty::STR)])));
    // Those with type arguments. That of an enum counts even where no case has it, and
    // one that leads to types without end is known by its name.
    let choice = |_: &mut World, _, own| vec![Field::required(name.name, own)];
    let one = w.generic_type(DeclKind::Enum, "Choice", choice);
    let other = w.generic_type(DeclKind::Enum, "OtherChoice", choice);
    let bare = w.generic_type(DeclKind::Enum, "Bare", |_, _, _| vec![]);
    let next = w.p.name("next");
    let endless = w.generic_type(DeclKind::Record, "Endless", |w, def, own| {
        let types = w.types();
        let deeper = types.list(own);
        let deeper = types.declared(def, &[deeper]);
        let deeper = types.nullable(deeper);
        vec![
            Field::required(name.name, own),
            Field::required(next, deeper),
        ]
    });
    let mut of = |def, arg| w.types().declared(def, &[arg]);
    all.extend([
        ("choice", of(one, Ty::STR)),
        ("choice_of_short", of(one, short)),
        ("choice_of_number", of(one, Ty::INT)),
        ("other_choice", of(other, Ty::STR)),
        ("bare", of(bare, Ty::STR)),
        ("bare_of_short", of(bare, short)),
        ("bare_of_number", of(bare, Ty::INT)),
        ("endless", of(endless, Ty::STR)),
        ("endless_of_shorts", of(endless, short)),
    ]);
    all
}

/// For each two of the types, by their places, whether row 6 leads from the one to the
/// other as the items of a stream.
fn becomes() -> Vec<Vec<bool>> {
    let (mut w, _) = world();
    let items = items(&mut w);
    let streams: Vec<Ty> = items.iter().map(|&(_, ty)| w.types().stream(ty)).collect();
    let mut pairs = Vec::new();
    for &from in &streams {
        for &to in &streams {
            pairs.push(w.function("becomes", &[("s", from)], to, |d| {
                let s = d.param(0);
                match from == to {
                    true => s,
                    false => d.converted(s, Conversion::Unrefine, to),
                }
            }));
        }
    }
    assert_eq!(w.types().settle(), []);
    let program = w.p.finish_unchecked();
    let errors = program.verify().expect_err("not each one becomes each");
    let refused = errors.iter().map(|error| match error {
        HirError::WrongType { at, .. } => program.body(at.body).owner,
        other => panic!("{other:?}"),
    });
    let refused: FxHashSet<_> = refused.collect();
    let may = |&def: &DefId| !refused.contains(&BodyOwner::Def(def));
    let may: Vec<bool> = pairs.iter().map(may).collect();
    may.chunks(streams.len()).map(<[bool]>::to_vec).collect()
}

/// Somebody reads streams of one type after the other, and those of one type refuse. It is
/// not clear if row 6 leads from one of the two types to the other, or from both to a
/// third one. The text says so for no other type.
#[test]
fn a_stream_counts_for_all_that_it_can_become() {
    let becomes = becomes();
    // Which types belong together, by the first of them.
    let mut first: Vec<usize> = (0..becomes.len()).collect();
    for (from, all) in becomes.iter().enumerate() {
        for (to, _) in all.iter().enumerate().filter(|&(_, &may)| may) {
            let (one, other) = (first[from].min(first[to]), first[from].max(first[to]));
            for own in &mut first {
                if *own == other {
                    *own = one;
                }
            }
        }
    }
    for made in 0..becomes.len() {
        let (mut w, [u, _]) = world();
        let other = w.error("Other");
        let items = items(&mut w);
        let mut reads = Vec::new();
        for (read, &(name, item)) in items.iter().enumerate() {
            let of = w.types().stream(item);
            // What is given out by a function counts by its type.
            let error = if read == made { u } else { other };
            let gives = w.function("gives", &[], of, |d| throwing(d, item, error));
            reads.push(w.function(name, &[], Ty::VOID, |d| {
                let all = d.call(gives, vec![]);
                d.read(all)
            }));
        }
        let program = w.finish();
        let answers = agree(&program.calls());
        for (read, &def) in reads.iter().enumerate() {
            let is_alike = first[made] == first[read];
            let expected = if is_alike { "unclear" } else { "-" };
            let (read, made) = (items[read].0, items[made].0);
            let found = kind(answers[&program.body(def)]);
            assert_eq!(found, expected, "{read}, where {made} refuses");
        }
    }
}

// ── On which ways ──────────────────────────────────────────────────────────

/// Wherever a stream goes, it is one of the type that it has there. What is made as a
/// stream of the first of two types is read as one of the second.
#[test]
fn a_stream_that_lost_refinements_is_known_on_every_way() {
    type Pair = fn(&mut World) -> (Ty, Ty);
    let pairs: [Pair; 6] = [
        |w| (text(w, 9), Ty::STR),
        |w| {
            let short = text(w, 9);
            let name = w.field("name", short);
            (w.record("Named", &[name]), record(w, &[("name", Ty::STR)]))
        },
        |w| {
            let short = text(w, 9);
            (w.types().list(short), w.types().list(Ty::STR))
        },
        |w| {
            let short = text(w, 9);
            let from = ring(w, &["One"], &[short]);
            (from, ring(w, &["Two", "Three"], &[Ty::STR; 2]))
        },
        |w| {
            let short = text(w, 9);
            let from = alias_ring(w, "Narrow", short);
            (from, alias_ring(w, "Wide", Ty::STR))
        },
        // Here the types are the same.
        |_| (Ty::STR, Ty::STR),
    ];
    for pair in pairs {
        let (mut w, [u, _]) = world();
        let (made, read) = pair(&mut w);
        let [from, to] = [made, read].map(|item| w.types().stream(item));
        let feed = w.function("feed", &[], from, |d| throwing(d, made, u));
        let widened = |d: &mut Draw<'_>| {
            let all = d.call(feed, vec![]);
            match from == to {
                true => all,
                false => d.converted(all, Conversion::Unrefine, to),
            }
        };
        let reads = w.function("reads", &[("all", to)], Ty::INT, |d| {
            let all = d.param(0);
            let read = d.read(all);
            and_one(d, read)
        });
        let keeps = w.function("keeps", &[("all", to)], Ty::INT, |d| d.int());
        let gives = w.function("gives", &[], to, widened);
        let retry = w.runner("app", "retry");
        let collect = w.entry("streams", "collect", &[], &["T"], |w, own| {
            let given = w.types().stream(own[0]);
            (vec![ParamForm::Value(given)], w.types().list(own[0]))
        });
        let list = w.types().list(read);
        let collects = w.types().function(&[to], list);
        let feeds = w.plain("app", "feeds", &[], &[collects], Ty::INT);
        let holds = record(&mut w, &[("all", to)]);
        let mut cases = Cases::new();
        for (way, expected) in [
            ("by_a_parameter", "U?"),
            ("by_a_result", "U?"),
            ("collected", "U?"),
            ("by_a_value_that_collects", "U?"),
            ("by_the_library", "U?"),
            ("out_of_a_list", "U?"),
            ("out_of_a_record", "U?"),
            ("out_of_a_block", "U?"),
            ("on_the_spot", "U?"),
            ("in_a_catch", "-"),
            ("only_given", "-"),
            ("only_made", "-"),
        ] {
            let def = w.function(way, &[], Ty::INT, |d| {
                let read = match way {
                    "by_a_parameter" => {
                        let all = widened(d);
                        d.call(reads, vec![all])
                    }
                    "only_given" => {
                        let all = widened(d);
                        d.call(keeps, vec![all])
                    }
                    "only_made" => d.call(gives, vec![]),
                    "collected" => {
                        let all = d.call(gives, vec![]);
                        d.collect(all)
                    }
                    "by_a_value_that_collects" | "by_the_library" => {
                        let (entry, type_args) = (collect, vec![read]);
                        let kind = ExprKind::Name(NameRef::Entry { entry, type_args });
                        let named = d.expr(collects, kind);
                        if way == "by_the_library" {
                            let given = ArgValue::Expr(named);
                            d.library(feeds, &[], vec![given], Ty::INT)
                        } else {
                            let (some, all) = (d.some_of(named), d.call(gives, vec![]));
                            d.call_value(some, vec![all])
                        }
                    }
                    _ => {
                        let all = match way {
                            "by_a_result" | "in_a_catch" => d.call(gives, vec![]),
                            "out_of_a_list" => {
                                let all = widened(d);
                                d.some_of(all)
                            }
                            "out_of_a_record" => {
                                let all = d.call(feed, vec![]);
                                let mut held = d.record(&[("all", all)]);
                                if from != to {
                                    held = d.converted(held, Conversion::Unrefine, holds);
                                }
                                d.field(held, "all", to)
                            }
                            "out_of_a_block" => {
                                let all = widened(d);
                                let block = d.thunk(all);
                                d.run(retry, block)
                            }
                            _ => widened(d),
                        };
                        d.read(all)
                    }
                };
                let read = and_one(d, read);
                if way != "in_a_catch" {
                    return read;
                }
                let one = d.int();
                d.catch(read, one)
            });
            cases.push((def, expected));
        }
        check(w, &cases);
    }
}

/// The default of a parameter can have one body for all type arguments. A stream that is
/// made there may be one of any type, and one that is read there may be any stream.
#[test]
fn a_stream_of_a_default_for_all_instances_may_be_any() {
    for (is_made_there, refuses, expected) in [
        (true, true, "U?"),
        (true, false, "-"),
        (false, true, "U?"),
        (false, false, "-"),
    ] {
        let (mut w, [u, _]) = world();
        let error = if refuses { u } else { w.error("Other") };
        // What fills the stream does not get it, so the type of that says nothing.
        let make = w.entry("stream", "stream", &[], &["T"], |w, own| {
            let block = w.types().function(&[], Ty::INT);
            let result = w.types().stream(own[0]);
            (vec![ParamForm::Value(block)], result)
        });
        let watch = w.entry("std.watch", "watch", &[], &["T"], |w, own| {
            (vec![], w.types().stream(own[0]))
        });
        let throws = |d: &mut Draw<'_>, item: Ty| {
            let thrown = d.throws(error);
            let block = d.thunk(thrown);
            let all = d.w.types().stream(item);
            d.library(make, &[item], vec![ArgValue::Expr(block)], all)
        };
        // Nobody knows which one it is that comes out of a list.
        let reads = |d: &mut Draw<'_>, item: Ty| {
            let all = d.w.types().stream(item);
            let all = d.library(watch, &[item], vec![], all);
            let some = d.some_of(all);
            let read = d.read(some);
            and_one(d, read)
        };
        // `fn holds<T>(x: T, g: int = …) -> int`.
        let holds = w.generic_with_default(
            "holds",
            &[Ty::INT],
            |_, _| Ty::INT,
            |d, own| match is_made_there {
                true => {
                    let all = throws(d, own);
                    and_one(d, all)
                }
                false => reads(d, own),
            },
            |d| d.int(),
        );
        let asked = match is_made_there {
            true => w.function("texts", &[], Ty::INT, |d| reads(d, Ty::STR)),
            false => {
                w.function("made", &[], Ty::INT, |d| {
                    let all = throws(d, Ty::STR);
                    and_one(d, all)
                });
                w.function("short", &[], Ty::INT, |d| {
                    let callee = Callee::Function {
                        def: holds,
                        type_args: vec![Ty::INT],
                    };
                    let args = positional(vec![d.int()], ArgParam::Param);
                    d.called_without(Ty::INT, callee, args, vec![1])
                })
            }
        };
        check(w, &vec![(asked, expected)]);
    }
}

// ── How deep ───────────────────────────────────────────────────────────────

/// Types are compared for eight levels: a stream, what is in it, and so on. What is below
/// that says nothing, so there it can be a doubt too many. It is never one too few.
#[test]
fn types_are_compared_for_eight_levels() {
    let of = |lists: usize, made: fn(&mut World) -> Ty| {
        let (mut w, [u, _]) = world();
        let mut items = [made(&mut w), Ty::STR];
        for _ in 0..lists {
            items = items.map(|item| w.types().list(item));
        }
        let [from, to] = items.map(|item| w.types().stream(item));
        w.function("made", &[], from, |d| throwing(d, items[0], u));
        let quiet = w.plain("std.watch", "quiet", &[], &[], to);
        let reads = w.function("reads", &[], Ty::INT, |d| {
            let all = d.library(quiet, &[], vec![], to);
            let some = d.some_of(all);
            let read = d.read(some);
            and_one(d, read)
        });
        let made = w.finish();
        let calls = made.calls();
        kind(Refusals::new(&calls).of(made.body(reads)))
    };
    for lists in [0, 1, 5, 6, 7, 8, 100] {
        assert_eq!(of(lists, |w| text(w, 9)), "unclear", "{lists} lists");
        let expected = if lists < 7 { "-" } else { "unclear" };
        assert_eq!(of(lists, |_| Ty::INT), expected, "{lists} lists");
    }
}
