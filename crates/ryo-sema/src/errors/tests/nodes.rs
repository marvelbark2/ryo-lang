//! What a node throws by itself, one program for each row of the table, and
//! what a route throws while it finds the values of its parameters.

use super::world::{Col, Draw, Has, Tabled, World, col, positional};
use crate::hir::{
    Arg, ArgParam, ArgValue, Callee, Conversion, ExprId, LiteralKind, Otherwise, Segment, Subject,
    Verb,
};
use crate::ty::{DefId, Ty};

// ── `throw` and `require` ──────────────────────────────────────────────────

/// What is thrown is the type of the operand: that of its declared error,
/// through aliases and the conversion to `Error`, and *any* for an `Error` that
/// came from somewhere.
#[test]
fn a_throw_adds_the_type_of_its_operand() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let own = w.types().declared(a, &[]);
    let alias = w.alias("Alias", own);
    let alias = w.alias("Again", alias);
    let any = w.lib_ty("Error", &[]);
    let declared = w.thrower("declared", a);
    let by_alias = w.function("by_alias", &[("e", alias)], Ty::INT, |d| {
        let error = d.param(0);
        d.throw(error)
    });
    let converted = w.function("converted", &[("e", alias)], Ty::INT, |d| {
        let error = d.param(0);
        let error = d.converted(error, Conversion::ToError, any);
        d.throw(error)
    });
    let unknown = w.function("unknown", &[("e", any)], Ty::INT, |d| {
        let error = d.param(0);
        d.throw(error)
    });
    let never = w.function("never", &[], Ty::INT, |d| {
        let thrown = d.throws(a);
        d.throw(thrown)
    });
    let wrong = w.function("wrong", &[], Ty::INT, |d| {
        let wrong = d.wrong(vec![]);
        d.throw(wrong)
    });
    w.finish().have(&[
        (declared, "A"),
        (by_alias, "A"),
        (converted, "A"),
        (unknown, "any"),
        (never, "A"),
        (wrong, "-"),
    ]);
}

#[test]
fn a_require_throws_what_it_says() {
    let mut w = World::new();
    let [a] = w.errors(["A"]);
    let any = w.lib_ty("Error", &[]);
    let mut of = |name: &str, params: &[(&str, Ty)], otherwise: &dyn Fn(&mut Draw<'_>) -> _| {
        w.function(name, params, Ty::INT, |d| {
            let yes = d.yes();
            let otherwise = otherwise(d);
            let (stmt, one) = (d.require(yes, otherwise), d.int());
            d.then(vec![stmt], one)
        })
    };
    let bare = of("bare", &[], &|_| Otherwise::Bare);
    let message = of("message", &[], &|d| Otherwise::Message(d.text()));
    let error = of("error", &[], &|d| Otherwise::Error(d.made(a, vec![])));
    let unknown = of("unknown", &[("e", any)], &|d| Otherwise::Error(d.param(0)));
    let refused = of("refused", &[], &|d| Otherwise::Error(d.wrong(vec![])));
    w.finish().have(&[
        (bare, "Forbidden"),
        (message, "Invalid"),
        (error, "A"),
        (unknown, "any"),
        (refused, "-"),
    ]);
}

#[test]
fn to_parse_may_be_invalid() {
    let mut w = World::new();
    let parses = w.function("parses", &[], Ty::INT, |d| {
        let text = d.text();
        let args = positional(vec![text], ArgParam::Param);
        d.called(Ty::INT, Callee::Parse(Ty::INT), args)
    });
    let converts = w.function("converts", &[], Ty::STR, |d| {
        let one = d.int();
        let args = positional(vec![one], ArgParam::Param);
        d.called(Ty::STR, Callee::Convert, args)
    });
    w.finish().have(&[(parses, "Invalid"), (converts, "-")]);
}

// ── Reading ────────────────────────────────────────────────────────────────

fn shelf(w: &mut World) -> Tabled {
    w.table("Shelf", &[col("n", Ty::INT)], Has::default())
}

/// `get` and `one` find a row or throw; the others say so in their value.
#[test]
fn a_row_that_is_not_there_is_not_found() {
    let mut w = World::new();
    let shelf = shelf(&mut w);
    let row = shelf.row;
    let maybe = w.types().nullable(row);
    let id = w.types().id(row);
    let get = w.function("get", &[("id", id)], row, |d| {
        let id = d.param(0);
        d.of_table(&shelf, "get", vec![id], row)
    });
    let one = w.function("one", &[], row, |d| {
        let query = d.query(&shelf);
        d.of_value(query, "one", vec![], row)
    });
    let first = w.function("first", &[], maybe, |d| {
        let query = d.query(&shelf);
        d.of_value(query, "first", vec![], maybe)
    });
    let count = w.function("count", &[], Ty::INT, |d| d.count(&shelf));
    w.finish().have(&[
        (get, "NotFound"),
        (one, "NotFound"),
        (first, "-"),
        (count, "-"),
    ]);
}

#[test]
fn only_one_of_an_sql_literal_throws() {
    let mut w = World::new();
    let sql = w.lib_ty("Sql", &[]);
    let of = ["one", "all", "first", "scalar", "run"].map(|name| {
        w.function(name, &[], Ty::INT, |d| {
            let sql = d.literal(sql, LiteralKind::Sql, "sql\"select 1\"");
            d.of_value(sql, name, vec![], Ty::INT)
        })
    });
    let expected = ["NotFound", "-", "-", "-", "-"];
    let made = w.finish();
    for (def, expected) in of.into_iter().zip(expected) {
        made.have(&[(def, expected)]);
    }
}

/// The place where a page starts comes from outside.
#[test]
fn a_page_after_something_may_be_invalid() {
    let mut w = World::new();
    let shelf = shelf(&mut w);
    let mut page = |name: &str, args: &[Option<&str>]| {
        w.function(name, &[], Ty::INT, |d| {
            let query = d.query(&shelf);
            let args = (0..).zip(args).map(|(n, label)| {
                let label = label.map(|label| d.w.name(label));
                Arg {
                    param: label.map_or(ArgParam::Position(n), |l| ArgParam::Label(l.symbol)),
                    label,
                    value: ArgValue::Expr(d.int()),
                }
            });
            let args = args.collect();
            d.operation(Subject::Value(query), "page", args, Ty::INT)
        })
    };
    let first = page("first", &[]);
    let by_place = page("by_place", &[None]);
    let by_label = page("by_label", &[Some("after")]);
    let after_size = page("after_size", &[Some("size"), Some("after")]);
    let only_size = page("only_size", &[Some("size")]);
    w.finish().have(&[
        (first, "-"),
        (by_place, "Invalid"),
        (by_label, "Invalid"),
        (after_size, "Invalid"),
        (only_size, "-"),
    ]);
}

/// A generated key is made of a text that somebody gives. A key that the table
/// declares is a value like others.
#[test]
fn a_generated_key_may_be_invalid() {
    let mut w = World::new();
    let shelf = shelf(&mut w);
    let has = Has {
        key: Some(0),
        ..Has::default()
    };
    let coded = w.table("Coded", &[col("code", Ty::INT)], has);
    let [generated, declared] =
        [("generated", &shelf), ("declared", &coded)].map(|(name, table)| {
            let id = w.types().id(table.row);
            w.function(name, &[], id, |d| {
                let text = d.text();
                d.of_table(table, "id", vec![text], id)
            })
        });
    w.finish().have(&[(generated, "Invalid"), (declared, "-")]);
}

// ── Writing ────────────────────────────────────────────────────────────────

/// `row.name(value)`, `query.name(value)`, or `Table.name(value)`.
#[derive(Clone, Copy)]
enum On {
    Row,
    Query,
    Table,
}

/// A function that writes. `draw` makes the value that is given, if there is
/// one.
fn writes(
    w: &mut World,
    table: &Tabled,
    on: On,
    name: &str,
    draw: &dyn Fn(&mut Draw<'_>) -> Vec<ExprId>,
) -> DefId {
    w.function(name, &[("row", table.row)], Ty::INT, |d| {
        let args = draw(d);
        match on {
            On::Table => d.of_table(table, name, args, Ty::INT),
            On::Row => {
                let row = d.param(0);
                d.of_value(row, name, args, Ty::INT)
            }
            On::Query => {
                let query = d.query(table);
                d.of_value(query, name, args, Ty::INT)
            }
        }
    })
}

/// A row at hand may be gone. A query finds what there is.
#[test]
fn a_row_that_changes_may_be_gone() {
    let mut w = World::new();
    let shelf = shelf(&mut w);
    let n = |d: &mut Draw<'_>| {
        let one = d.int();
        vec![d.record(&[("n", one)])]
    };
    let nothing = |_: &mut Draw<'_>| vec![];
    let all = [
        (writes(&mut w, &shelf, On::Row, "update", &n), "NotFound"),
        (writes(&mut w, &shelf, On::Query, "update", &n), "-"),
        (
            writes(&mut w, &shelf, On::Row, "delete", &nothing),
            "NotFound",
        ),
        (writes(&mut w, &shelf, On::Query, "delete", &nothing), "-"),
    ];
    w.finish().have(&all);
}

/// A row that others name cannot go, unless they go with it (§17.7).
#[test]
fn a_deletion_that_others_forbid_is_a_conflict() {
    let mut w = World::new();
    let nothing = |_: &mut Draw<'_>| vec![];
    let mut found = Vec::new();
    for (name, cascades) in [("Kept", false), ("Gone", true)] {
        let table = w.table(name, &[col("n", Ty::INT)], Has::default());
        let other = Col {
            cascades,
            ..col("of", table.row)
        };
        w.table(&format!("Of{name}"), &[other], Has::default());
        let row = writes(&mut w, &table, On::Row, "delete", &nothing);
        let query = writes(&mut w, &table, On::Query, "delete", &nothing);
        found.push([row, query]);
    }
    let [kept, gone] = [found[0], found[1]];
    w.finish().have(&[
        (kept[0], "NotFound Conflict"),
        (kept[1], "Conflict"),
        (gone[0], "NotFound"),
        (gone[1], "-"),
    ]);
}

/// What must be unique may be there already.
#[test]
fn what_is_unique_may_be_a_conflict() {
    let unique = Col {
        is_unique: true,
        ..col("n", Ty::INT)
    };
    // A table, and whether it has something unique.
    type Declares = (Col, fn() -> Has<'static>, bool);
    let declares: [Declares; 4] = [
        (col("n", Ty::INT), Has::default, false),
        (unique, Has::default, true),
        (
            col("n", Ty::INT),
            || Has {
                key: Some(0),
                ..Has::default()
            },
            true,
        ),
        (
            col("n", Ty::INT),
            || Has {
                uniques: vec![vec![0]],
                ..Has::default()
            },
            true,
        ),
    ];
    let one = |d: &mut Draw<'_>| {
        let one = d.int();
        vec![d.record(&[("n", one)])]
    };
    let many = |d: &mut Draw<'_>| {
        let one = one(d);
        vec![d.list(one)]
    };
    for (column, has, conflicts) in declares {
        let mut w = World::new();
        let table = w.table("Shelf", &[column], has());
        let made = [
            writes(&mut w, &table, On::Table, "insert", &one),
            writes(&mut w, &table, On::Table, "insert_many", &many),
            writes(&mut w, &table, On::Table, "upsert", &one),
            writes(&mut w, &table, On::Query, "update", &one),
        ];
        let row = writes(&mut w, &table, On::Row, "update", &one);
        let deletes = writes(&mut w, &table, On::Query, "delete", &|_| vec![]);
        let (all, of_row) = match conflicts {
            true => ("Conflict", "NotFound Conflict"),
            false => ("-", "NotFound"),
        };
        let made: Vec<_> = made.map(|def| (def, all)).into();
        let program = w.finish();
        program.have(&made);
        program.have(&[(row, of_row), (deletes, "-")]);
    }
}

/// What a column takes may be refused by the database: a text, wherever it is
/// in the value, and the key of a row that is not there.
#[test]
fn a_value_that_is_written_may_be_invalid() {
    let mut w = World::new();
    let shelf = shelf(&mut w);
    let texts = w.types().list(Ty::STR);
    let field = w.field("deep", texts);
    let record = w.record("Deep", &[field]);
    let maybe = w.types().nullable(record);
    let id = w.types().id(shelf.row);
    let columns: [(Ty, Ty, bool); 9] = [
        (Ty::STR, Ty::STR, true),
        (Ty::SECRET, Ty::SECRET, true),
        (Ty::JSON, Ty::JSON, true),
        (texts, texts, true),
        (maybe, maybe, true),
        (shelf.row, id, true),
        (Ty::INT, Ty::INT, false),
        (Ty::BYTES, Ty::BYTES, false),
        // A key that is only a value here, and no relation.
        (id, id, false),
    ];
    let mut all = Vec::new();
    for (n, (ty, value, is_refused)) in columns.into_iter().enumerate() {
        let columns = [col("n", Ty::INT), col("x", ty)];
        let table = w.table(&format!("T{n}"), &columns, Has::default());
        let expected = match is_refused {
            true => "Invalid",
            false => "-",
        };
        let row = w.function("row", &[], value, |d| {
            let nothing = d.wrong(vec![]);
            d.throw(nothing)
        });
        let with_text = |d: &mut Draw<'_>| {
            let value = d.call(row, vec![]);
            vec![d.record(&[("x", value)])]
        };
        let without = |d: &mut Draw<'_>| {
            let one = d.int();
            vec![d.record(&[("n", one)])]
        };
        for name in ["insert", "upsert"] {
            all.push((
                writes(&mut w, &table, On::Table, name, &with_text),
                expected,
            ));
            all.push((writes(&mut w, &table, On::Table, name, &without), "-"));
        }
        all.push((
            writes(&mut w, &table, On::Query, "update", &with_text),
            expected,
        ));
        all.push((writes(&mut w, &table, On::Query, "update", &without), "-"));
        let many = |d: &mut Draw<'_>| {
            let one = with_text(d);
            vec![d.list(one)]
        };
        all.push((
            writes(&mut w, &table, On::Table, "insert_many", &many),
            expected,
        ));
    }
    w.finish().have(&all);
}

/// What is given may have its type by another name: the fields of the elements of
/// a list are found behind it, and those of a record.
#[test]
fn a_value_that_is_written_may_have_an_alias() {
    let mut w = World::new();
    let columns = [col("n", Ty::INT), col("x", Ty::STR)];
    let table = w.table("Note", &columns, Has::default());
    let mut all = Vec::new();
    for (field, ty, expected) in [("x", Ty::STR, "Invalid"), ("n", Ty::INT, "-")] {
        let field = w.field(field, ty);
        let one = w.types().record(&[field]);
        let many = w.types().list(one);
        for (name, ty) in [("insert", one), ("insert_many", many)] {
            let new = w.alias("New", ty);
            let again = w.alias("Again", new);
            for given in [ty, new, again] {
                let def = w.function(name, &[("given", given)], Ty::INT, |d| {
                    let given = d.param(0);
                    d.of_table(&table, name, vec![given], Ty::INT)
                });
                all.push((def, expected));
            }
        }
    }
    w.finish().have(&all);
}

/// A default gives its column a value, but not in an `update`. A condition of
/// the table is asked by both, and not by a deletion.
#[test]
fn a_default_is_written_and_a_condition_is_asked() {
    let mut w = World::new();
    let named = Col {
        has_default: true,
        ..col("name", Ty::STR)
    };
    let table = w.table("Shelf", &[col("n", Ty::INT), named], Has::default());
    w.default(table.defaults[0], Ty::STR, |d| d.text());
    // Nothing can be wrong with a number.
    let counted = Col {
        has_default: true,
        ..col("count", Ty::INT)
    };
    let calm = [col("n", Ty::INT), counted, col("name", Ty::STR)];
    let calm = w.table("Calm", &calm, Has::default());
    w.default(calm.defaults[0], Ty::INT, |d| d.int());
    let has = Has {
        invariants: 1,
        ..Has::default()
    };
    let checked = w.table("Checked", &[col("n", Ty::INT)], has);
    let one = |d: &mut Draw<'_>| {
        let one = d.int();
        vec![d.record(&[("n", one)])]
    };
    let all = [
        (writes(&mut w, &table, On::Table, "insert", &one), "Invalid"),
        (writes(&mut w, &table, On::Query, "update", &one), "-"),
        (writes(&mut w, &calm, On::Table, "insert", &one), "-"),
        (
            writes(&mut w, &checked, On::Table, "insert", &one),
            "Invalid",
        ),
        (
            writes(&mut w, &checked, On::Query, "update", &one),
            "Invalid",
        ),
        (
            writes(&mut w, &checked, On::Query, "delete", &|_| vec![]),
            "-",
        ),
    ];
    w.finish().have(&all);
}

// ── Errors by name ─────────────────────────────────────────────────────────

/// An error that the application calls `NotFound` is another one, and one that
/// the library of the program does not have adds nothing.
#[test]
fn an_error_of_the_library_is_known_by_its_place() {
    let mut w = World::new();
    let own = w.error("NotFound");
    let shelf = shelf(&mut w);
    let row = shelf.row;
    let both = w.function("both", &[], row, |d| {
        let (yes, error) = (d.yes(), d.made(own, vec![]));
        let stmts = vec![d.require(yes, Otherwise::Error(error))];
        let query = d.query(&shelf);
        let one = d.of_value(query, "one", vec![], row);
        d.then(stmts, one)
    });
    w.finish().have(&[(both, "NotFound NotFound")]);

    let mut w = World::with_errors(50, &["Invalid"]);
    let own = w.error("NotFound");
    let shelf = super::nodes::shelf(&mut w);
    let row = shelf.row;
    let one = w.function("one", &[], row, |d| {
        let query = d.query(&shelf);
        d.of_value(query, "one", vec![], row)
    });
    let throws = w.thrower("throws", own);
    w.finish().have(&[(one, "-"), (throws, "NotFound")]);
}

// ── Routes ─────────────────────────────────────────────────────────────────

/// What it takes to find the value of a parameter, by where it comes from
/// (§12.4). A body that is too large is no error of the route.
#[test]
fn a_route_throws_what_its_parameters_do() {
    let mut w = World::new();
    let shelf = shelf(&mut w);
    let link = w.lib_ty("LinkToken", &[]);
    let socket = w.lib_ty("Socket", &[Ty::INT, Ty::INT]);
    let bytes = w.types().stream(Ty::BYTES);
    let field = w.field("n", Ty::INT);
    let record = w.record("Search", &[field]);
    let name = w.name("p");
    let field = Some(w.name("n"));
    let one = Segment::Param { name, field: None };
    let by_field = Segment::Param { name, field };
    let in_path = |segment: &Segment| vec![segment.clone()];
    let found = "NotFound Invalid";
    let read = "BadRequest NotFound UnsupportedMediaType Invalid";
    let cases = [
        // The path: a value, the rest of it, and a row.
        (Verb::Get, in_path(&one), Ty::INT, found),
        (Verb::Get, in_path(&Segment::Rest(name)), Ty::STR, found),
        (Verb::Get, in_path(&by_field), shelf.row, found),
        // The query: a row, the fields of a record, a value.
        (Verb::Get, vec![], shelf.row, found),
        (Verb::Get, vec![], record, found),
        (Verb::Get, vec![], Ty::INT, found),
        // The body: a record, `json`, and the bytes.
        (Verb::Post, vec![], record, read),
        (Verb::Post, vec![], Ty::JSON, read),
        (Verb::Post, vec![], bytes, found),
        // What the server has.
        (Verb::Ws, vec![], socket, "-"),
        (Verb::Get, vec![], link, "Forbidden NotFound Invalid"),
    ];
    let mut all = Vec::new();
    for (verb, path, ty, expected) in cases {
        let route = w.route(verb, &path, &[("p", ty)], |d| match verb {
            Verb::Ws => d.block(vec![], None),
            _ => d.int(),
        });
        all.push((route, expected));
    }
    let none = w.route(Verb::Get, &[], &[], |d| d.int());
    all.push((none, "-"));
    w.finish().have(&all);
}
