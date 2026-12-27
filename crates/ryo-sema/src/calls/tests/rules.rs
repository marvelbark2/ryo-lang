//! What each node does: defaults, function values, the header of a route, and
//! where something is given.

use super::fold::Fold;
use super::harbour::col;
use super::policies::Guarded;
use super::world::{Draw, Made, World, acts_of, decoded, defaulted, nodes_where, positional};
use crate::calls::library::library_def;
use crate::calls::order::each_use;
use crate::calls::{Act, Calls, Doer, Gaps, Known, Order, Place, Unit};
use crate::effects;
use crate::hir::{
    Arg, ArgParam, ArgValue, BodyKind, BodyOwner, Call, CallForm, Callee, ContextRef, Conversion,
    ExprId, ExprKind, LocalId, LocalOrigin, NameRef, Over, PatKind, PlaceRoot, PlaceStep,
    ResultConversion, ResultRow, SiteKind, StepKind, StmtId, StmtKind, Subject, Target, Verb,
};
use crate::ty::{
    DeclKind, DefId, EntryRef, Field, Id, LibraryPart, ParamDefault, ParamOwner, Presence, SiteId,
    Ty, Types,
};
use crate::web::routes::{RouteOption, flag};
use ryo_sig::{Effect, Effects};

fn runs(unit: Unit) -> Act<'static> {
    Act::Runs(Doer::Unit(unit))
}

fn given(place: Place, what: Doer<'static>) -> Act<'static> {
    Act::Given { place, what }
}

/// Whether the acts have this one, compared as text: a doer may borrow from
/// the program.
#[track_caller]
fn has(acts: &[Act<'_>], act: &Act<'_>) {
    assert!(acts.contains(act), "{act:?} is not among {acts:#?}");
}

#[track_caller]
fn lacks(acts: &[Act<'_>], act: &Act<'_>) {
    assert!(!acts.contains(act), "{act:?} is among {acts:#?}");
}

/// A program with a context, which the default of a parameter or a field reads
/// to be seen.
fn with_context() -> (World, DefId) {
    let mut w = World::new();
    let user = w.context("user", Ty::INT, |d| d.int());
    (w, user)
}

// ── Defaults ───────────────────────────────────────────────────────────────

/// A record that is made from one with fewer fields gets the defaults of those
/// that it lacks (§5.11, row 8).
#[test]
fn a_conversion_runs_the_defaults_that_it_fills_in() {
    let (mut w, user) = with_context();
    let (full, default) = w.with_default("Full", |d| d.context(user));
    let few = w.record("Few", &[("n", Ty::INT)]);
    let f = w.function("f", &[("few", few)], full, |d| {
        let operand = d.param(0);
        let conversion = Conversion::Record {
            dropped: Vec::new(),
            filled: vec![d.w.p.name("d")],
        };
        d.expr(
            full,
            ExprKind::Convert {
                operand,
                conversion,
            },
        )
    });
    let made = w.finish();
    let acts = acts_of(&made.calls(), made.unit(f));
    assert_eq!(acts, [runs(Unit::Body(made.site(default)))]);
}

/// A call runs the default of each parameter that it leaves out, whatever it
/// calls (§7.1(2)): a job, a function of a client, an entry of the library, or
/// a case of an enum.
#[test]
fn a_call_runs_the_defaults_of_what_it_leaves_out() {
    let (mut w, user) = with_context();
    let read = |d: &mut Draw<'_>| d.context(user);
    let params = [("n", Ty::INT), ("d", Ty::INT)];
    let (job, sites) = w.job("tidy", &params, 1, |d| d.nothing());
    w.default(sites[0], Ty::INT, read);
    let [ask] = w.client([("ask", Verb::Get, Ty::INT, Ty::INT, Effect::NetRead)], &[]);
    w.default_of_client(ask, read);
    let part = w.prelude("coll");
    let sign = |_: &mut Types, _: &[Ty]| (vec![Ty::INT, Ty::INT], Ty::INT);
    let entry = w.entry_without(part, "pick", &[], 1, sign);
    let owner = BodyOwner::EntryDefault { entry, param: 1 };
    w.body(owner, BodyKind::Default, &[], Ty::INT, read);
    let shape = w.declare(DeclKind::Enum, "Shape", &[]);
    let (n, field) = (w.p.name("n"), w.p.name("d"));
    let kind = SiteKind::FieldDefault {
        case: Some(0),
        field,
    };
    let site = w.p.site(shape, kind, w.span);
    let field = defaulted(w.types(), "d", Ty::INT, site, &[]);
    w.fill(shape, &[Field::required(n, Ty::INT), field]);
    w.default(site, Ty::INT, read);
    let shape = w.types().declared(shape, &[]);
    let callee = Callee::Library {
        entry,
        type_args: Vec::new(),
        job: None,
        choices: Vec::new(),
    };
    let all = [
        (Callee::Job(job), Ty::VOID),
        (Callee::ClientFn(ask), Ty::INT),
        (callee, Ty::INT),
        (Callee::Case(0), shape),
    ];
    let all = all.map(|(callee, ty)| {
        let without = w.function("without", &[], Ty::VOID, |d| {
            let one = positional(vec![d.int()], ArgParam::Param);
            let called = d.called_without(ty, callee.clone(), one, vec![1]);
            d.only(called)
        });
        let with = w.function("with", &[], Ty::VOID, |d| {
            let both = positional(vec![d.int(), d.int()], ArgParam::Param);
            let called = d.called(ty, callee, both);
            d.only(called)
        });
        (without, with)
    });
    let made = w.finish();
    let fold = made.calls();
    let fold = Fold::of(&fold);
    let reads = |def| {
        fold.all_contexts(made.unit(def))
            .contains(&ContextRef::Def(user))
    };
    assert_eq!(all.map(|(without, _)| reads(without)), [true; 4]);
    assert_eq!(all.map(|(_, with)| reads(with)), [false; 4]);
}

/// A column for which the value may lack a field may take its default (§5.6).
#[test]
fn a_column_that_may_be_left_out_may_take_its_default() {
    let (mut w, user) = with_context();
    let [note] = w.tables(["Note"]);
    let columns = [col("title", Ty::STR), col("rank", Ty::INT).default()];
    let sites = w.has(note, &columns, &[], &[]);
    w.default(sites.defaults[0], Ty::INT, |d| d.context(user));
    let row = w.row(note);
    let (title, rank) = (w.p.name("title"), w.p.name("rank"));
    let all = [Presence::Required, Presence::Optional].map(|presence| {
        let fields = [
            Field::required(title, Ty::STR),
            Field::new(rank, Ty::INT, presence),
        ];
        let new = w.types().record(&fields);
        w.function("add", &[("new", new)], row, |d| {
            let new = d.param(0);
            d.of_table(note, "insert", vec![new], row)
        })
    });
    let made = w.finish();
    let calls = made.calls();
    let default = runs(Unit::Body(made.site(sites.defaults[0])));
    let runs = all.map(|def| acts_of(&calls, made.unit(def)).contains(&default));
    assert_eq!(runs, [false, true]);
}

/// A field that is absent in what a request brings takes its default, at any
/// depth (§24.4(1)).
#[test]
fn a_decoder_runs_the_defaults_of_absent_fields() {
    for verb in [Verb::Get, Verb::Post] {
        let (mut w, user) = with_context();
        let (line, default) = w.with_default("Line", |d| d.context(user));
        let lines = w.types().list(line);
        let lines = w.types().nullable(lines);
        let input = w.record("Input", &[("lines", lines)]);
        let route = w.define_without_name_here();
        w.route_header(route, verb, &[("input", input, None)], Vec::new(), None);
        w.route_body(route, &[("input", input)]);
        let made = w.finish();
        let calls = made.calls();
        let header = decoded(&calls, calls.header(made.body(route)));
        has(&header, &runs(Unit::Body(made.site(default))));
    }
}

/// So does one of a message, which throws nothing out of the call, and one of a
/// text that the program decodes.
#[test]
fn messages_and_texts_are_decoded_with_defaults() {
    let (mut w, user) = with_context();
    let (line, default) = w.with_default("Line", |d| d.context(user));
    let sockets = w.prelude("sockets");
    let each = w.entry(sockets, "each", &["In"], |types, own| {
        (vec![types.function(own, Ty::VOID)], Ty::VOID)
    });
    let json = w.prelude("json");
    let decode = w.entry(json, "decode", &["T"], |_, own| (vec![Ty::JSON], own[0]));
    let listens = w.function("listens", &[], Ty::VOID, |d| {
        let block = d.lambda(&[("m", line)], |d, _| d.nothing());
        d.library(each, vec![line], vec![block], Ty::VOID)
    });
    let decodes = w.function("decodes", &[("j", Ty::JSON)], line, |d| {
        let text = d.param(0);
        d.library(decode, vec![line], vec![text], line)
    });
    let made = w.finish();
    let calls = made.calls();
    let unit = Unit::Body(made.site(default));
    let acts = decoded(&calls, &acts_of(&calls, made.unit(listens)));
    has(&acts, &given(Place::Message, Doer::Unit(unit)));
    lacks(&acts, &runs(unit));
    let acts = decoded(&calls, &acts_of(&calls, made.unit(decodes)));
    has(&acts, &runs(unit));
}

/// `fn g<T>(x: T, n: int = …)`, whose default is another body for each `T`.
fn generic(w: &mut World, user: DefId, args: &[Ty]) -> (DefId, SiteId) {
    let g = w.define("g");
    let site = w.p.site(g, SiteKind::ParamDefault(1), w.span);
    let own = w.type_param(ParamOwner::Def(g), 0, "T");
    let params = [
        ("x", own, ParamDefault::None),
        ("n", Ty::INT, ParamDefault::Site(site)),
    ];
    w.signature(g, &["T"], &params, Ty::INT);
    for (n, &arg) in args.iter().enumerate() {
        w.body(
            BodyOwner::Def(g),
            BodyKind::Function,
            &[arg],
            Ty::INT,
            |d| {
                d.take(&[("x", arg), ("n", Ty::INT)]);
                d.param(1)
            },
        );
        let owner = BodyOwner::Site(site);
        w.body(owner, BodyKind::Default, &[arg], Ty::INT, |d| match n {
            0 => d.context(user),
            _ => d.int(),
        });
    }
    (g, site)
}

fn call_generic(d: &mut Draw<'_>, g: DefId, arg: Ty) -> ExprId {
    let value = if arg == Ty::INT { d.int() } else { d.text() };
    let callee = Callee::Function {
        def: g,
        type_args: vec![arg],
    };
    let args = positional(vec![value], ArgParam::Param);
    d.called_without(Ty::INT, callee, args, vec![1])
}

/// Each use of a default of something generic runs the body that was made for
/// its type arguments, and no other one.
#[test]
fn a_use_of_a_generic_default_has_its_own_body() {
    let (mut w, user) = with_context();
    let (g, site) = generic(&mut w, user, &[Ty::INT, Ty::STR]);
    let uses = [("a", Ty::INT), ("b", Ty::STR)].map(|(name, arg)| {
        (
            arg,
            w.function(name, &[], Ty::INT, |d| call_generic(d, g, arg)),
        )
    });
    let made = w.finish();
    let calls = made.calls();
    for (arg, def) in uses {
        let body = |owner| Unit::Body(made.program.body_of(owner, &[arg]).expect("it has one"));
        let expected = [
            runs(body(BodyOwner::Def(g))),
            runs(body(BodyOwner::Site(site))),
        ];
        assert_eq!(acts_of(&calls, made.unit(def)), expected);
    }
}

/// The same for a field, whose arguments stand beside the site.
#[test]
fn a_generic_record_has_a_default_for_each_argument() {
    let (mut w, user) = with_context();
    let boxed = w.declare(DeclKind::Record, "Boxed", &["T"]);
    let own = w.types().decl_param(boxed, 0);
    let name = w.p.name("d");
    let kind = SiteKind::FieldDefault {
        case: None,
        field: name,
    };
    let site = w.p.site(boxed, kind, w.span);
    let value = w.p.name("x");
    let field = defaulted(w.types(), "d", Ty::INT, site, &[own]);
    w.fill(boxed, &[Field::required(value, own), field]);
    let mut uses = Vec::new();
    for (name, arg) in [("a", Ty::INT), ("b", Ty::STR)] {
        w.body(
            BodyOwner::Site(site),
            BodyKind::Default,
            &[arg],
            Ty::INT,
            |d| {
                if arg == Ty::INT {
                    d.context(user)
                } else {
                    d.int()
                }
            },
        );
        let ty = w.types().declared(boxed, &[arg]);
        let def = w.function(name, &[], ty, |d| {
            let value = if arg == Ty::INT { d.int() } else { d.text() };
            let args = positional(vec![value], ArgParam::Param);
            d.called_without(ty, Callee::Record(ty), args, vec![1])
        });
        uses.push((arg, def));
    }
    let made = w.finish();
    let calls = made.calls();
    for (arg, def) in uses {
        let body = made.program.body_of(BodyOwner::Site(site), &[arg]);
        let expected = [runs(Unit::Body(body.expect("it has one")))];
        assert_eq!(acts_of(&calls, made.unit(def)), expected);
    }
}

/// A default that nobody has written out has no act: the bodies of other
/// instances are not taken for it.
#[test]
fn a_default_without_a_body_is_not_that_of_another_instance() {
    let (mut w, user) = with_context();
    let (g, _) = generic(&mut w, user, &[Ty::INT]);
    let f = w.function("f", &[], Ty::INT, |d| call_generic(d, g, Ty::STR));
    let made = w.finish_unchecked();
    let calls = made.calls();
    assert_eq!(acts_of(&calls, made.unit(f)), []);
    let order = Order::of(&calls);
    assert!(Gaps::of(&calls, &order).contains(made.unit(f)));
}

/// What goes through a type that holds itself with larger arguments comes to
/// an end, and misses nothing on the way.
#[test]
fn a_type_that_grows_is_walked_to_its_end() {
    let (mut w, user) = with_context();
    let note = w.table("Note", &[("title", Ty::STR)]);
    let (line, default) = w.with_default("Line", |d| d.context(user));
    let row = w.row(note);
    let id = w.types().id(row);
    let nest = w.declare(DeclKind::Record, "Nest", &["T"]);
    let own = w.types().decl_param(nest, 0);
    let larger = w.types().list(own);
    let below = w.types().declared(nest, &[larger]);
    let below = w.types().nullable(below);
    let fields = [("own", own), ("id", id), ("line", line), ("below", below)];
    let fields: Vec<Field> = fields
        .iter()
        .map(|&(name, ty)| Field::required(w.p.name(name), ty))
        .collect();
    w.fill(nest, &fields);
    let input = w.types().declared(nest, &[Ty::INT]);
    let route = w.define_without_name_here();
    w.route_header(
        route,
        Verb::Post,
        &[("input", input, None)],
        Vec::new(),
        None,
    );
    w.route_body(route, &[("input", input)]);
    let (made, _) = logs(w, &[input]);
    assert!(made.program.types.grows(nest));
    let calls = made.calls();
    let header = decoded(&calls, calls.header(made.body(route)));
    has(&header, &runs(Unit::Body(made.site(default))));
}

/// Types share what is read of a part that they have in common, a type that
/// holds itself is read once, and one in which nothing happens has no decoder.
#[test]
fn a_part_of_two_types_is_decoded_once() {
    let (mut w, user) = with_context();
    let json = w.prelude("json");
    let decode = w.entry(json, "decode", &["T"], |_, own| (vec![Ty::JSON], own[0]));
    let (line, default) = w.with_default("Line", |d| d.context(user));
    let tree = w.declare(DeclKind::Record, "Tree", &[]);
    let of_tree = w.types().declared(tree, &[]);
    let below = w.types().list(of_tree);
    let fields = [("line", line), ("below", below)];
    let fields = fields.map(|(name, ty)| Field::required(w.p.name(name), ty));
    w.fill(tree, &fields);
    let plain = w.record("Plain", &[("n", Ty::INT)]);
    let reads = [line, of_tree, plain].map(|ty| {
        w.function("f", &[("j", Ty::JSON)], ty, |d| {
            let json = d.param(0);
            d.library(decode, vec![ty], vec![json], ty)
        })
    });
    let made = w.finish();
    let calls = made.calls();
    let decoder = |def| {
        let acts = acts_of(&calls, made.unit(def));
        let mut all = acts.iter().filter_map(|act| match act {
            Act::Runs(Doer::Unit(Unit::Decoder(id))) => Some(*id),
            _ => None,
        });
        (all.next(), all.next())
    };
    let [(of_line, None), (Some(of_tree), None), (None, None)] = reads.map(decoder) else {
        panic!("one for each type in which something happens");
    };
    let of_line = of_line.expect("it has a default");
    let default = runs(Unit::Body(made.site(default)));
    let expected = [default];
    assert_eq!(calls.decoder(of_line), expected);
    has(calls.decoder(of_tree), &runs(Unit::Decoder(of_line)));
    let all = decoded(&calls, calls.decoder(of_tree));
    assert_eq!(all, expected);
}

/// Whether a decoder can wait is whether a default that it runs can, by the
/// slots, however deep that is. A type with an error in it leaves a gap.
#[test]
fn a_decoder_waits_for_its_defaults() {
    let (mut w, user) = with_context();
    let json = w.prelude("json");
    let decode = w.entry(json, "decode", &["T"], |_, own| (vec![Ty::JSON], own[0]));
    let (slow, waiting) = w.with_default("Slow", |d| d.context(user));
    let (fast, direct) = w.with_default("Fast", |d| d.int());
    let slow = w.record("HasSlow", &[("held", slow), ("next", fast)]);
    let wrong = w.record("Wrong", &[("held", Ty::ERROR)]);
    let reads = [slow, fast, wrong].map(|ty| {
        w.function("f", &[("j", Ty::JSON)], ty, |d| {
            let json = d.param(0);
            d.library(decode, vec![ty], vec![json], ty)
        })
    });
    let mut made = w.finish_unchecked();
    let waits = |made: &Made| {
        let calls = made.calls();
        reads.map(|def| {
            let body = made.body(def);
            let mut nodes = calls.unit_nodes(Unit::Body(body)).into_iter();
            nodes.any(|node| effects::can_wait(&calls, body, node))
        })
    };
    // Nothing is said of a default yet, so it may.
    assert_eq!(waits(&made), [true, true, false]);
    for (site, waits) in [(waiting, true), (direct, false)] {
        let body = made.site(site);
        made.program.body_mut(body).slots.can_wait = Some(waits);
    }
    assert_eq!(waits(&made), [true, false, false]);
    let calls = made.calls();
    let gaps = Gaps::of(&calls, &Order::of(&calls));
    let gaps = reads.map(|def| gaps.contains(made.unit(def)));
    assert_eq!(gaps, [false, false, true]);
}

// ── The library ────────────────────────────────────────────────────────────

/// A function for each type, which logs a value of it.
fn logs(mut w: World, types: &[Ty]) -> (Made, Vec<DefId>) {
    let part = LibraryPart::Module(w.p.name("std.log"));
    let log = w.entry(part, "info", &["T"], |_, own| (vec![own[0]], Ty::VOID));
    w.info(log).waits = true;
    let mut all = Vec::new();
    for (n, &ty) in types.iter().enumerate() {
        all.push(w.function(&format!("log{n}"), &[("x", ty)], Ty::VOID, |d| {
            let value = d.param(0);
            d.library(log, vec![ty], vec![value], Ty::VOID)
        }));
    }
    (w.finish(), all)
}

fn can_wait(calls: &Calls<'_>, unit: Unit) -> bool {
    let (Unit::Body(body) | Unit::Lambda(body, _)) = unit else {
        panic!("{unit:?} has no nodes");
    };
    let nodes = calls.unit_nodes(unit);
    nodes
        .iter()
        .any(|&node| calls.waits(body, node, &|_| false))
}

/// To encode a value takes time only if there may be markup in it (D-71).
#[test]
fn to_log_a_value_waits_only_for_markup() {
    let mut w = World::new();
    let note = w.table("Note", &[("title", Ty::STR)]);
    let row = w.row(note);
    let id = w.types().id(row);
    let plain = w.record("Plain", &[("n", Ty::INT), ("id", id)]);
    let deep = w.record("Deep", &[("page", Ty::HTML), ("plain", plain)]);
    let deep = w.types().list(deep);
    let deep = w.types().map(Ty::STR, deep);
    let choice = w.declare(DeclKind::Enum, "Choice", &[]);
    let name = w.p.name("page");
    w.fill(choice, &[Field::required(name, Ty::HTML)]);
    let choice = w.types().declared(choice, &[]);
    // Each holds the next with a larger argument.
    let mut nests = Vec::new();
    for (name, held) in [("Bare", Ty::INT), ("Marked", Ty::HTML)] {
        let nest = w.declare(DeclKind::Record, name, &["T"]);
        let own = w.types().decl_param(nest, 0);
        let larger = w.types().list(own);
        let below = w.types().declared(nest, &[larger]);
        let below = w.types().nullable(below);
        let names = ["held", "below"].map(|name| w.p.name(name));
        let fields = [
            Field::required(names[0], held),
            Field::required(names[1], below),
        ];
        w.fill(nest, &fields);
        nests.push(nest);
    }
    let [bare, marked] = nests[..] else {
        unreachable!()
    };
    let all = [
        (plain, false),
        (deep, true),
        (choice, true),
        (w.types().declared(bare, &[Ty::INT]), false),
        (w.types().declared(bare, &[Ty::HTML]), true),
        (w.types().declared(marked, &[Ty::INT]), true),
    ];
    let types: Vec<Ty> = all.iter().map(|&(ty, _)| ty).collect();
    let (made, defs) = logs(w, &types);
    let calls = made.calls();
    for (&(ty, waits), def) in all.iter().zip(defs) {
        let shown = made.program.types.show(ty).to_string();
        assert_eq!(can_wait(&calls, made.unit(def)), waits, "{shown}");
    }
    // The same without a node; and what nobody has looked at may hold some.
    let (log, _) = made.program.library().next().expect("the entry");
    let ask = |ty| calls.entry_waits(log, &[ty]);
    assert_eq!([ask(plain), ask(deep), ask(Ty::TIME)], [false, true, true]);
}

/// `Error` stands for every error of the program.
#[test]
fn an_error_of_any_type_may_hold_markup() {
    for (held, waits) in [(Ty::STR, false), (Ty::HTML, true)] {
        let mut w = World::new();
        let own = w.declare(DeclKind::Error, "Own", &[]);
        let name = w.p.name("page");
        w.fill(own, &[Field::required(name, held)]);
        let any = w.any_error;
        let any = w.types().declared(any, &[]);
        let (made, defs) = logs(w, &[any]);
        assert_eq!(can_wait(&made.calls(), made.unit(defs[0])), waits);
    }
}

/// An `sql` literal that is sent elsewhere uses the network and not the
/// database (§20.6(3)), and is one all the same.
#[test]
fn an_sql_literal_elsewhere_goes_over_the_network() {
    let mut w = World::new();
    let sql = w.sql;
    let sql = w.types().declared(sql, &[]);
    let mut all = Vec::new();
    for (name, on, effect) in [
        ("all", false, Effect::DbRead),
        ("run", false, Effect::DbWrite),
        ("all", true, Effect::NetRead),
        ("run", true, Effect::NetWrite),
    ] {
        let n = all.len();
        let def = w.function(&format!("f{n}"), &[("q", sql)], Ty::INT, |d| {
            let query = d.param(0);
            let mut args = Vec::new();
            if on {
                let label = d.w.name("on");
                args.push(Arg {
                    param: ArgParam::Label(label.symbol),
                    label: Some(label),
                    value: ArgValue::Expr(d.text()),
                });
            }
            let kind = ExprKind::Operation {
                subject: Subject::Value(query),
                name: d.w.name(name),
                args,
                it: None,
            };
            d.expr(Ty::INT, kind)
        });
        all.push((def, effect));
    }
    let made = w.finish();
    let calls = made.calls();
    for (def, effect) in all {
        let effects = Effects::NONE.with(effect);
        let waits = true;
        let expected = [Act::Does { effects, waits }, Act::Sql];
        assert_eq!(acts_of(&calls, made.unit(def)), expected);
    }
}

/// While nobody has said what the conversion of a result does, it may wait,
/// and it has the effects that its row always has.
#[test]
fn a_converted_result_is_not_taken_for_harmless() {
    let mut w = World::new();
    let note = w.table("Note", &[("title", Ty::STR)]);
    let response = w.response;
    let response = w.types().declared(response, &[]);
    let row = w.row(note);
    let query = w.types().query(row);
    let mut all = Vec::new();
    let known = Some((Effects::NONE, false));
    for (is_query, said) in [(false, None), (false, known), (true, None)] {
        let route = w.define_without_name_here();
        w.route_header(route, Verb::Get, &[], Vec::new(), None);
        let owner = BodyOwner::Def(route);
        w.body(owner, BodyKind::Route, &[], response, |d| {
            let (operand, row) = match is_query {
                true => (d.value_of(query), ResultRow::Query),
                false => (d.text(), ResultRow::Data),
            };
            let result = ResultConversion {
                operand: Some(operand),
                row,
                effects: said.map(|(effects, _)| effects),
                can_wait: said.map(|(_, waits)| waits),
            };
            d.expr(response, ExprKind::ResultConversion(result))
        });
        all.push(route);
    }
    let made = w.finish_unchecked();
    let calls = made.calls();
    let does = |def: DefId| {
        let unit = made.unit(def);
        let body = made.body(def);
        let nodes = nodes_where(&calls, unit, |e| matches!(e, ExprKind::ResultConversion(_)));
        calls.acts(body, nodes[0]).to_vec()
    };
    let read = Effects::NONE.with(Effect::DbRead);
    let expected = [(Effects::NONE, true), (Effects::NONE, false), (read, true)];
    let units = [all[0], all[1], all[2]].map(|def| made.unit(def));
    for (def, (effects, waits)) in all.into_iter().zip(expected) {
        assert_eq!(does(def), [Act::Does { effects, waits }]);
    }
    let gaps = Gaps::of(&calls, &Order::of(&calls));
    let [unknown, known, unknown_query] = units;
    assert!(gaps.contains(unknown) && gaps.contains(unknown_query));
    assert!(!gaps.contains(known));
}

/// The key of a row that comes in a message is looked up where a policy says who
/// can read the table (§12.4(9)). One in a text that the program decodes by
/// itself is only read (§24.4).
#[test]
fn only_what_comes_from_outside_is_looked_up() {
    let mut g = Guarded::new();
    let key = g.w.id_of(g.issue);
    let input = g.w.record("Input", &[("issue", key)]);
    let part = g.w.prelude("json");
    let decode = |_: &mut Types, own: &[Ty]| (vec![Ty::JSON], own[0]);
    let decode = g.w.entry(part, "decode", &["T"], decode);
    let part = g.w.prelude("sockets");
    let each = g.w.entry(part, "each", &["In"], |types, own| {
        (vec![types.function(own, Ty::VOID)], Ty::VOID)
    });
    let listens = g.w.function("listens", &[], Ty::VOID, |d| {
        let block = d.lambda(&[("m", input)], |d, _| d.nothing());
        d.library(each, vec![input], vec![block], Ty::VOID)
    });
    let decodes = g.w.function("decodes", &[("j", Ty::JSON)], input, |d| {
        let text = d.param(0);
        d.library(decode, vec![input], vec![text], input)
    });
    let made = g.w.finish();
    let calls = made.calls();
    let reads = [listens, decodes].map(|def| {
        let acts = decoded(&calls, &acts_of(&calls, made.unit(def)));
        acts.contains(&Act::Reads(g.issue))
    });
    assert_eq!(reads, [true, false]);
}

/// A step over a stream runs its function when somebody reads, as a producer.
#[test]
fn a_step_over_a_stream_runs_later() {
    let mut w = World::new();
    let streams = w.prelude("streams");
    let ints = w.types().stream(Ty::INT);
    let all = ["map", "filter"].map(|name| {
        let step = w.entry(streams, name, &["T"], |types, own| {
            let stream = types.stream(own[0]);
            (vec![stream, types.function(own, own[0])], stream)
        });
        w.function(name, &[("s", ints)], ints, |d| {
            let stream = d.param(0);
            let block = d.lambda(&[("n", Ty::INT)], |d, own| d.local(own[0]));
            d.library(step, vec![Ty::INT], vec![stream, block], ints)
        })
    });
    let made = w.finish();
    let calls = made.calls();
    for def in all {
        let what = Doer::Unit(made.lambda(def, 0));
        has(
            &acts_of(&calls, made.unit(def)),
            &given(Place::Producer, what),
        );
    }
}

// ── Function values ────────────────────────────────────────────────────────

/// `apply(f)` of the program, for a function with this type.
fn applies(w: &mut World, function: Ty) -> DefId {
    let apply = w.define("apply");
    w.function_at(apply, &[("f", function)], Ty::VOID, |d| d.nothing());
    apply
}

/// A function `f` that gives something to `apply`: the statements before the
/// call and what is given, which `draw` makes of the parameter of `f`.
fn what_is_given(
    ty: Ty,
    mut w: World,
    draw: impl FnOnce(&mut Draw<'_>) -> (Vec<StmtId>, ExprId),
) -> (Made, DefId) {
    let thunk = w.thunk(Ty::INT);
    let apply = applies(&mut w, thunk);
    let f = w.function("f", &[("x", ty)], Ty::VOID, |d| {
        let (stmts, value) = draw(d);
        let call = d.call(apply, vec![value]);
        d.block(stmts, Some(call))
    });
    (w.finish(), f)
}

/// A function that comes from somewhere is counted by its type, as if it were
/// called there (§10.3(4)).
#[test]
fn a_function_value_that_is_given_counts_by_its_type() {
    let mut w = World::new();
    let thunk = w.thunk(Ty::INT);
    let all = w.types().list(thunk);
    let (made, f) = what_is_given(all, w, |d| {
        let all = d.param(0);
        (Vec::new(), d.first(all))
    });
    let calls = made.calls();
    let summary = Doer::Unit(Unit::Values(made.program.types.identity(thunk)));
    let acts = acts_of(&calls, made.unit(f));
    has(&acts, &given(Place::Handed, summary));
    lacks(&acts, &given(Place::Handed, Doer::Value));
}

/// A parameter of the declaration that is passed on: its giver has counted it.
#[test]
fn a_parameter_that_is_passed_on_adds_nothing() {
    let mut w = World::new();
    let thunk = w.thunk(Ty::INT);
    let (made, f) = what_is_given(thunk, w, |d| (Vec::new(), d.param(0)));
    let calls = made.calls();
    let param = made.program.body(made.body(f)).params[0];
    let acts = acts_of(&calls, made.unit(f));
    has(&acts, &given(Place::Handed, Doer::Param(param)));
    assert_eq!(acts.len(), 2, "{acts:?}");
}

/// The same where it was tested for `null` before.
#[test]
fn a_parameter_that_may_be_null_is_one_too() {
    let mut w = World::new();
    let thunk = w.thunk(Ty::INT);
    let maybe = w.types().nullable(thunk);
    let (made, f) = what_is_given(maybe, w, |d| {
        let value = d.param(0);
        (Vec::new(), d.narrowed(value))
    });
    let param = made.program.body(made.body(f)).params[0];
    let acts = acts_of(&made.calls(), made.unit(f));
    has(&acts, &given(Place::Handed, Doer::Param(param)));

    let mut w = World::new();
    let thunk = w.thunk(Ty::INT);
    let maybe = w.types().nullable(thunk);
    let f = w.function("f", &[("g", maybe)], Ty::INT, |d| {
        let value = d.param(0);
        let value = d.narrowed(value);
        d.call_value(value, Vec::new())
    });
    let made = w.finish();
    let param = made.program.body(made.body(f)).params[0];
    let expected = [Act::Runs(Doer::Param(param))];
    assert_eq!(acts_of(&made.calls(), made.unit(f)), expected);
}

/// In the default of a parameter those before it are parameters too: whoever
/// calls the function has given them.
#[test]
fn an_earlier_parameter_is_one_too() {
    let mut w = World::new();
    let thunk = w.thunk(Ty::INT);
    let apply = applies(&mut w, thunk);
    let f = w.define("f");
    let mut sites = [0; 2].map(|_| None);
    for (n, site) in (1..).zip(&mut sites) {
        *site = Some(w.p.site(f, SiteKind::ParamDefault(n), w.span));
    }
    let [called, passed] = sites.map(|site| site.expect("it was made"));
    let params = [
        ("g", thunk, ParamDefault::None),
        ("a", Ty::INT, ParamDefault::Site(called)),
        ("b", Ty::VOID, ParamDefault::Site(passed)),
    ];
    w.signature(f, &[], &params, Ty::INT);
    let earlier = |d: &mut Draw<'_>| {
        let name = d.w.p.name("g");
        let local = d.b.param(name, thunk, d.w.span, LocalOrigin::Earlier(0));
        (local, d.local(local))
    };
    let mut locals = Vec::new();
    w.body(
        BodyOwner::Site(called),
        BodyKind::Default,
        &[],
        Ty::INT,
        |d| {
            let (local, value) = earlier(d);
            locals.push(local);
            d.call_value(value, Vec::new())
        },
    );
    w.body(
        BodyOwner::Site(passed),
        BodyKind::Default,
        &[],
        Ty::VOID,
        |d| {
            let (local, value) = earlier(d);
            locals.push(local);
            d.call(apply, vec![value])
        },
    );
    let made = w.finish_unchecked();
    let calls = made.calls();
    let acts = acts_of(&calls, Unit::Body(made.site(called)));
    assert_eq!(acts, [Act::Runs(Doer::Param(locals[0]))]);
    let acts = acts_of(&calls, Unit::Body(made.site(passed)));
    has(&acts, &given(Place::Handed, Doer::Param(locals[1])));
}

/// `let` gives a name to what is known: a lambda, a function, a parameter, or
/// another such name.
#[test]
fn a_function_with_a_local_name_is_still_known() {
    let build = |which: usize| {
        let mut w = World::new();
        let thunk = w.thunk(Ty::INT);
        let named = w.function("named", &[], Ty::INT, |d| d.int());
        let (made, f) = what_is_given(thunk, w, |d| {
            let value = match which {
                0 => d.lambda(&[], |d, _| d.int()),
                1 => d.function(named),
                _ => d.param(0),
            };
            let (first, own) = d.bind("a", value);
            let own = d.local(own);
            let (second, again) = d.bind("b", own);
            let again = d.local(again);
            (vec![first, second], again)
        });
        (made, f, named)
    };
    for which in 0..3 {
        let (made, f, named) = build(which);
        let calls = made.calls();
        let what = match which {
            0 => Doer::Unit(made.lambda(f, 0)),
            1 => Doer::Unit(made.unit(named)),
            _ => Doer::Param(made.program.body(made.body(f)).params[0]),
        };
        let acts = acts_of(&calls, made.unit(f));
        has(&acts, &given(Place::Handed, what.clone()));
        // How long it takes is not said by the name (D-47(4)).
        has(&acts, &given(Place::Handed, Doer::Value));
        // Where it is made it is a value like any other, with policies on.
        if which < 2 {
            has(&acts, &Act::Names(what));
        }
        if which == 0 {
            assert!(!calls.policies_are_off(made.body(f), Some(Id::new(0))));
        }
        let summary = |act: &Act<'_>| {
            matches!(
                act,
                Act::Given {
                    what: Doer::Unit(Unit::Values(_)),
                    ..
                }
            )
        };
        assert!(!acts.iter().any(summary), "{acts:?}");
    }
}

/// A variable may have been given another function, so nothing is known.
#[test]
fn a_variable_is_no_name_for_a_function() {
    let mut w = World::new();
    let thunk = w.thunk(Ty::INT);
    let (made, f) = what_is_given(thunk, w, |d| {
        let value = d.lambda(&[], |d, _| d.int());
        let (stmt, own) = d.variable("a", value);
        let own = d.local(own);
        (vec![stmt], own)
    });
    let summary = Doer::Unit(Unit::Values(made.program.types.identity(thunk)));
    let acts = acts_of(&made.calls(), made.unit(f));
    has(&acts, &given(Place::Handed, summary));
}

/// A call through a local name counts by the type, even if the function that
/// it is a name for is known (§10.3(4)).
#[test]
fn a_call_through_a_local_counts_by_its_type() {
    let mut w = World::new();
    let thunk = w.thunk(Ty::INT);
    let f = w.function("f", &[], Ty::INT, |d| {
        let value = d.lambda(&[], |d, _| d.int());
        let (stmt, own) = d.bind("a", value);
        let own = d.local(own);
        let call = d.call_value(own, Vec::new());
        d.block(vec![stmt], Some(call))
    });
    let made = w.finish();
    let summary = Unit::Values(made.program.types.identity(thunk));
    has(&acts_of(&made.calls(), made.unit(f)), &runs(summary));
}

/// What is put into a list, a record or a case is not given to anybody.
#[test]
fn a_function_value_in_a_record_adds_nothing() {
    let mut w = World::new();
    let thunk = w.thunk(Ty::INT);
    let held = w.record("Held", &[("f", thunk)]);
    let all = w.types().list(thunk);
    let f = w.function("f", &[("fs", all)], held, |d| {
        let all = d.param(0);
        let first = d.first(all);
        let args = positional(vec![first], ArgParam::Param);
        d.called(held, Callee::Record(held), args)
    });
    let made = w.finish();
    let expected = [given(Place::Handed, Doer::Value)];
    assert_eq!(acts_of(&made.calls(), made.unit(f)), expected);
}

/// A parameter `(() -> int)?`: the program's own functions may run what they get
/// for it, and those of the library keep it (SFI-254).
#[test]
fn a_parameter_that_may_lack_a_function_runs_it_in_the_program() {
    let mut w = World::new();
    let thunk = w.thunk(Ty::INT);
    let maybe = w.types().nullable(thunk);
    let apply = applies(&mut w, maybe);
    let part = w.prelude("web_limits");
    let rate = w.entry(part, "rate", &[], |_, _| (vec![maybe], Ty::INT));
    let all = w.types().list(thunk);
    let f = w.function("f", &[("fs", all), ("g", maybe)], Ty::VOID, |d| {
        let lambda = d.lambda(&[], |d, _| d.int());
        let lambda = d.nullable(lambda);
        let first = d.call(apply, vec![lambda]);
        let lambda = d.lambda(&[], |d, _| d.int());
        let lambda = d.nullable(lambda);
        let second = d.library(rate, Vec::new(), vec![lambda], Ty::INT);
        let all = d.param(0);
        let value = d.first(all);
        let value = d.nullable(value);
        let third = d.library(rate, Vec::new(), vec![value], Ty::INT);
        // Through a function value, whose type says the same.
        d.all(vec![second, third, first])
    });
    let made = w.finish();
    let calls = made.calls();
    let acts = acts_of(&calls, made.unit(f));
    let summary = Unit::Values(made.program.types.identity(thunk));
    has(&acts, &given(Place::Handed, Doer::Unit(made.lambda(f, 0))));
    has(&acts, &given(Place::Kept, Doer::Unit(made.lambda(f, 1))));
    has(&acts, &given(Place::Kept, Doer::Unit(summary)));
}

/// A call waits for a function that it is given if it runs it, and not for one
/// that it keeps (D-47). An operation that only makes a query waits too, since
/// what its function calls without need of the row is called there: without it
/// the function around would have the form of one that never waits.
#[test]
fn a_call_waits_for_what_it_runs_and_not_for_what_it_keeps() {
    let mut w = World::new();
    let table = w.table("Issue", &[]);
    let row = w.row(table);
    let thunk = w.thunk(Ty::INT);
    let maybe = w.types().nullable(thunk);
    let part = w.prelude("web_limits");
    let keeps = w.entry(part, "rate", &[], |_, _| (vec![maybe], Ty::INT));
    let runs = w.entry(part, "runs", &[], |_, _| (vec![thunk], Ty::INT));
    let load = w.function("load", &[], Ty::INT, |d| d.count(table));
    let block = |d: &mut Draw<'_>| d.lambda(&[], |d, _| d.call(load, Vec::new()));
    let query = w.types().query(row);
    let decides = |calls: bool| {
        move |d: &mut Draw<'_>| {
            let decides = d.lambda(&[("row", row)], |d, _| {
                let first = if calls {
                    d.call(load, Vec::new())
                } else {
                    d.int()
                };
                let second = d.int();
                d.equal(first, second)
            });
            d.of_table(table, "where", vec![decides], query)
        }
    };
    let all = [
        w.function("runs_it", &[], Ty::INT, |d| {
            let block = block(d);
            d.library(runs, Vec::new(), vec![block], Ty::INT)
        }),
        w.function("keeps_it", &[], Ty::INT, |d| {
            let block = block(d);
            let block = d.nullable(block);
            d.library(keeps, Vec::new(), vec![block], Ty::INT)
        }),
        w.function("decides", &[], query, decides(true)),
        w.function("only_compares", &[], query, decides(false)),
    ];
    let made = w.finish();
    let calls = made.calls();
    let waits = all.map(|def| Fold::of(&calls).answer(made.unit(def)).waits);
    assert_eq!(waits, [true, false, true, false]);
}

/// The parameter of a lambda is none of the function around: the list is made
/// by somebody whom nobody asks.
#[test]
fn the_parameter_of_a_lambda_counts_by_its_type() {
    let mut w = World::new();
    let thunk = w.thunk(Ty::BOOL);
    let all = w.types().list(thunk);
    let part = w.prelude("coll");
    let every = w.entry(part, "every", &["T"], |types, own| {
        (
            vec![types.list(own[0]), types.function(own, Ty::BOOL)],
            Ty::BOOL,
        )
    });
    let by_lambda = w.function("by_lambda", &[("hs", all)], Ty::BOOL, |d| {
        let list = d.param(0);
        let block = d.lambda(&[("h", thunk)], |d, own| {
            let own = d.local(own[0]);
            d.call_value(own, Vec::new())
        });
        d.library(every, vec![thunk], vec![list, block], Ty::BOOL)
    });
    let by_loop = w.function("by_loop", &[("hs", all)], Ty::VOID, |d| {
        let list = d.param(0);
        d.each_with(Over::List(list), thunk, |d, own| {
            let own = d.local(own);
            let call = d.call_value(own, Vec::new());
            d.only(call)
        })
    });
    // One of the declaration is one also inside a lambda.
    let inside = w.function("inside", &[("h", thunk)], Ty::BOOL, |d| {
        let own = d.params[0];
        let block = d.lambda(&[("n", Ty::INT)], |d, _| {
            let own = d.local(own);
            d.call_value(own, Vec::new())
        });
        let one = d.int();
        let ones = d.list(vec![one]);
        d.library(every, vec![Ty::INT], vec![ones, block], Ty::BOOL)
    });
    let made = w.finish();
    let calls = made.calls();
    let summary = runs(Unit::Values(made.program.types.identity(thunk)));
    assert_eq!(
        acts_of(&calls, made.lambda(by_lambda, 0)),
        std::slice::from_ref(&summary)
    );
    has(&acts_of(&calls, made.unit(by_loop)), &summary);
    let param = made.program.body(made.body(inside)).params[0];
    let expected = [Act::Runs(Doer::Param(param))];
    assert_eq!(acts_of(&calls, made.lambda(inside, 0)), expected);
}

/// A type that holds an error has no identity. Nothing is counted for it, and
/// the unit is one of which something is unknown.
#[test]
fn a_function_value_of_an_unknown_type_leaves_a_gap() {
    let mut w = World::new();
    let thunk = w.thunk(Ty::ERROR);
    let all = w.types().list(thunk);
    let apply = applies(&mut w, thunk);
    let f = w.function("f", &[("fs", all)], Ty::VOID, |d| {
        let all = d.param(0);
        let first = d.first(all);
        d.call(apply, vec![first])
    });
    let made = w.finish_unchecked();
    let calls = made.calls();
    has(
        &acts_of(&calls, made.unit(f)),
        &given(Place::Handed, Doer::Value),
    );
    let order = Order::of(&calls);
    assert!(Gaps::of(&calls, &order).contains(made.unit(f)));
}

/// What is in a `Deferred` counts for the page, which goes on without it
/// (§14.7).
#[test]
fn a_deferred_component_is_named() {
    let mut w = World::new();
    let part = w.function("part", &[], Ty::HTML, |d| d.markup());
    let page = w.function("page", &[], Ty::HTML, |d| {
        let component = d.function(part);
        let of = d.w.name("of");
        let args = vec![Arg {
            param: ArgParam::Label(of.symbol),
            label: Some(of),
            value: ArgValue::Expr(component),
        }];
        let kind = ExprKind::Operation {
            subject: Subject::Markup,
            name: d.w.name("Deferred"),
            args,
            it: None,
        };
        d.expr(Ty::HTML, kind)
    });
    let made = w.finish();
    let calls = made.calls();
    let expected = [Act::Names(Doer::Unit(made.unit(part)))];
    assert_eq!(acts_of(&calls, made.unit(page)), expected);
}

/// `<Deferred of={G} x=…>` for `G<T>(x: T, n: int = …)`: the default that it
/// leaves out is the one for the type that is given.
#[test]
fn a_deferred_component_has_the_defaults_of_its_type_arguments() {
    let mut w = World::new();
    let user = w.context("user", Ty::INT, |d| d.int());
    let g = w.define("G");
    let site = w.p.site(g, SiteKind::ParamDefault(1), w.span);
    let own = w.type_param(ParamOwner::Def(g), 0, "T");
    let params = [
        ("x", own, ParamDefault::None),
        ("n", Ty::INT, ParamDefault::Site(site)),
    ];
    w.signature(g, &["T"], &params, Ty::HTML);
    for arg in [Ty::STR, Ty::INT] {
        let owner = BodyOwner::Def(g);
        w.body(owner, BodyKind::Function, &[arg], Ty::HTML, |d| {
            d.take(&[("x", arg), ("n", Ty::INT)]);
            d.markup()
        });
        let owner = BodyOwner::Site(site);
        w.body(owner, BodyKind::Default, &[arg], Ty::INT, |d| match arg {
            Ty::STR => d.context(user),
            _ => d.int(),
        });
    }
    let pages = [Ty::STR, Ty::INT].map(|arg| {
        w.function("Page", &[], Ty::HTML, |d| {
            let ty = d.w.types().function(&[arg, Ty::INT], Ty::HTML);
            let type_args = vec![arg];
            let component = NameRef::Function { def: g, type_args };
            let of = d.expr(ty, ExprKind::Name(component));
            let x = if arg == Ty::INT { d.int() } else { d.text() };
            let args = [("of", of), ("x", x)].map(|(name, value)| {
                let name = d.w.name(name);
                Arg {
                    param: ArgParam::Label(name.symbol),
                    label: Some(name),
                    value: ArgValue::Expr(value),
                }
            });
            let kind = ExprKind::Operation {
                subject: Subject::Markup,
                name: d.w.name("Deferred"),
                args: args.into(),
                it: None,
            };
            d.expr(Ty::HTML, kind)
        })
    });
    let made = w.finish();
    let calls = made.calls();
    let fold = Fold::of(&calls);
    let user = ContextRef::Def(user);
    let found = pages.map(|page| fold.answer(made.unit(page)).contexts.contains(&user));
    assert_eq!(found, [true, false]);
    let gaps = Gaps::of(&calls, &Order::of(&calls));
    assert!(pages.iter().all(|&page| !gaps.contains(made.unit(page))));
}

// ── The header of a route ──────────────────────────────────────────────────

/// The entry `rate`, whose last parameter keeps a function.
fn rate(w: &mut World) -> EntryRef {
    let part = w.prelude("web_limits");
    let key = w.thunk(Ty::STR);
    let key = w.types().nullable(key);
    w.entry(part, "rate", &[], |_, _| (vec![key], Ty::INT))
}

fn is_given(header: &[Act<'_>], unit: Unit) -> Option<Place> {
    header.iter().find_map(|act| match act {
        Act::Given { place, what } if *what == Doer::Unit(unit) => Some(*place),
        _ => None,
    })
}

/// A route has what the functions in its options do, named or written there
/// (§12.6(2), §12.8). One that makes a page of an error is none of them.
#[test]
fn a_function_named_in_an_option_counts_for_the_route() {
    let mut w = World::new();
    let rate = rate(&mut w);
    let by_user = w.function("by_user", &[], Ty::STR, |d| d.text());
    let page = w.function("Page", &[("n", Ty::INT)], Ty::HTML, |d| d.markup());
    let page_ty = w.types().function(&[Ty::INT], Ty::HTML);
    let made = w.group(Verb::Post, &["rate_limit", "invalid"], &["use", "host"]);
    w.value(made.inner[0], Ty::INT, |d| {
        let key = d.function(by_user);
        let key = d.nullable(key);
        d.library(rate, Vec::new(), vec![key], Ty::INT)
    });
    w.value(made.inner[1], page_ty, |d| d.function(page));
    w.value(made.outer[0], page_ty, |d| {
        d.lambda(&[("n", Ty::INT)], |d, _| d.markup())
    });
    let host = w.thunk(Ty::INT);
    w.value(made.outer[1], host, |d| d.lambda(&[], |d, _| d.int()));
    let (route, middleware, host) = (made.route, made.outer[0], made.outer[1]);
    let made = w.finish();
    let calls = made.calls();
    let header = calls.header(made.body(route));
    assert_eq!(is_given(header, made.unit(by_user)), Some(Place::Handed));
    assert_eq!(is_given(header, made.unit(page)), Some(Place::Page));
    let first = |site| Unit::Lambda(made.site(site), Id::new(0));
    assert_eq!(is_given(header, first(host)), Some(Place::Handed));
    // The functions of `use` have slots of their own, which T-WB-02 reads.
    assert_eq!(is_given(header, first(middleware)), None);
}

/// A lambda in an option is one of the route, and what it runs comes with it.
#[test]
fn a_lambda_in_an_option_counts_for_the_route() {
    let mut w = World::new();
    let rate = rate(&mut w);
    let made = w.group(Verb::Get, &["rate_limit"], &[]);
    w.value(made.inner[0], Ty::INT, |d| {
        let key = d.lambda(&[], |d, _| d.text());
        let key = d.nullable(key);
        d.library(rate, Vec::new(), vec![key], Ty::INT)
    });
    let (route, option) = (made.route, made.inner[0]);
    let made = w.finish();
    let calls = made.calls();
    let key = Unit::Lambda(made.site(option), Id::new(0));
    assert_eq!(
        is_given(calls.header(made.body(route)), key),
        Some(Place::Handed)
    );
}

/// An option that yields a function which it does not name says no more than
/// the type of that function.
#[test]
fn an_option_that_yields_a_function_counts_by_its_type() {
    let mut w = World::new();
    let thunk = w.thunk(Ty::HTML);
    let all = w.types().list(thunk);
    let list = w.define("list");
    w.signature(list, &[], &[], all);
    w.body(BodyOwner::Def(list), BodyKind::Function, &[], all, |d| {
        let one = d.lambda(&[], |d, _| d.markup());
        d.list(vec![one])
    });
    let made = w.group(Verb::Get, &["error_page"], &[]);
    w.value(made.inner[0], thunk, |d| {
        let all = d.call(list, Vec::new());
        d.first(all)
    });
    let route = made.route;
    let made = w.finish();
    let calls = made.calls();
    let summary = Unit::Values(made.program.types.identity(thunk));
    assert_eq!(
        is_given(calls.header(made.body(route)), summary),
        Some(Place::Page)
    );
}

/// Of a page the route has what it reads, and nothing that it does (§13.6(3)). It
/// does not throw to the route, does not make it wait and outlives any `sudo`.
#[test]
fn a_page_is_only_read_for_the_route() {
    let place = Place::Page;
    assert!(!place.throws() && !place.waits() && !place.is_over());
    let (mut w, user) = with_context();
    let note = w.table("Note", &[]);
    let send = w.prelude("doers");
    let send = w.entry(send, "send", &[], |_, _| (Vec::new(), Ty::INT));
    let info = w.info(send);
    (info.effects, info.waits) = (Effects::NONE.with(Effect::NetWrite), true);
    let page = w.function("Page", &[], Ty::HTML, |d| {
        let read = [d.context(user), d.count(note)];
        let sent = d.library(send, Vec::new(), Vec::new(), Ty::INT);
        let stmts = read.into_iter().chain([sent]).map(|one| d.stmt(one));
        let stmts = stmts.collect();
        let markup = d.markup();
        d.block(stmts, Some(markup))
    });
    let page_ty = w.thunk(Ty::HTML);
    let made = w.group(Verb::Get, &[], &["error_page"]);
    w.value(made.outer[0], page_ty, |d| d.function(page));
    let route = made.route;
    let made = w.finish();
    let calls = made.calls();
    let fold = Fold::of(&calls);
    let (own, route) = (fold.answer(made.unit(page)), fold.answer(made.unit(route)));
    let does = [Effect::DbRead, Effect::NetWrite].into_iter().collect();
    assert_eq!((own.effects, own.waits), (does, true));
    assert_eq!(route.contexts, [ContextRef::Def(user)].into());
    assert_eq!(route.read, [note].into());
    assert_eq!((route.effects, route.waits), (Effects::NONE, false));
}

/// Of an option that a route and its group have, the inner one is in force;
/// and a group's option that says nothing about such a route adds nothing.
#[test]
fn an_option_that_is_not_in_force_adds_nothing() {
    let cases: [(Verb, &[&str], &[&str], bool); 8] = [
        (Verb::Get, &["error_page"], &["error_page"], false),
        (Verb::Get, &[], &["error_page"], true),
        (Verb::Ws, &[], &["error_page"], false),
        (Verb::Ws, &[], &["rate_limit"], true),
        (Verb::Get, &[], &["cache"], true),
        (Verb::Post, &[], &["cache"], false),
        (Verb::Get, &[], &["transaction"], false),
        (Verb::Post, &[], &["transaction"], true),
    ];
    for (verb, of_route, of_group, counts) in cases {
        let mut w = World::new();
        let thunk = w.thunk(Ty::INT);
        let made = w.group(verb, of_route, of_group);
        for &site in made.inner.iter().chain(&made.outer) {
            w.value(site, thunk, |d| d.lambda(&[], |d, _| d.int()));
        }
        let (route, inner, outer) = (made.route, made.inner, made.outer);
        let made = w.finish();
        let calls = made.calls();
        let header = calls.header(made.body(route));
        let first = |site| Unit::Lambda(made.site(site), Id::new(0));
        assert_eq!(
            is_given(header, first(outer[0])).is_some(),
            counts,
            "{verb:?}: {of_group:?}"
        );
        for site in inner {
            assert!(is_given(header, first(site)).is_some(), "{verb:?}");
        }
    }
}

/// Which options of a group hold for which routes in it: for a safe `get`, one
/// that is not safe, a `post` and a `ws` (§12.8, §16.4(11)).
#[test]
fn an_option_of_a_group_reaches_the_routes_that_can_have_it() {
    let all = [
        ("public", [true, true, true, true]),
        ("safe", [false, false, false, false]),
        ("transaction", [false, true, true, false]),
        ("isolation", [false, true, true, false]),
        ("timeout", [true, true, true, true]),
        ("max_body", [true, true, true, true]),
        ("rate_limit", [true, true, true, true]),
        ("idempotent", [false, false, false, false]),
        ("cors", [true, true, true, true]),
        ("cache", [true, true, false, false]),
        ("invalid", [false, false, false, false]),
        ("error_page", [true, true, true, false]),
        ("use", [true, true, true, true]),
        ("host", [true, true, true, true]),
    ];
    let routes = [
        (Verb::Get, true),
        (Verb::Get, false),
        (Verb::Post, false),
        (Verb::Ws, false),
    ];
    for (name, expected) in all {
        let option = RouteOption::from_name(name).expect("it is one");
        let found = routes.map(|(verb, is_safe)| option.reaches(verb, is_safe));
        assert_eq!(found, expected, "{name}");
    }
}

/// A `get` that says that it is not safe has the transaction of its group.
#[test]
fn a_get_that_is_not_safe_is_reached_by_a_transaction() {
    for (says, counts) in [(false, true), (true, false)] {
        let mut w = World::new();
        let thunk = w.thunk(Ty::INT);
        let made = w.group(Verb::Get, &["safe"], &["transaction"]);
        w.value(
            made.inner[0],
            Ty::BOOL,
            |d| if says { d.yes() } else { d.no() },
        );
        w.value(made.outer[0], thunk, |d| d.lambda(&[], |d, _| d.int()));
        let (route, outer, inner) = (made.route, made.outer[0], made.inner[0]);
        let made = w.finish();
        let calls = made.calls();
        let own = Unit::Lambda(made.site(outer), Id::new(0));
        let header = calls.header(made.body(route));
        assert_eq!(is_given(header, own).is_some(), counts);
        assert_eq!(flag(&made.program, inner), Some(says));
        assert_eq!(flag(&made.program, outer), None);
    }
}

/// A key that `=>` does not give runs the default of the function's parameter,
/// which the header does not repeat.
#[test]
fn a_route_runs_the_defaults_of_the_function_that_it_names() {
    let (mut w, user) = with_context();
    let show = w.define("show");
    let site = w.p.site(show, SiteKind::ParamDefault(0), w.span);
    w.signature(
        show,
        &[],
        &[("n", Ty::INT, ParamDefault::Site(site))],
        Ty::STR,
    );
    w.body(
        BodyOwner::Def(show),
        BodyKind::Function,
        &[],
        Ty::STR,
        |d| {
            d.take(&[("n", Ty::INT)]);
            d.text()
        },
    );
    w.body(
        BodyOwner::Site(site),
        BodyKind::Default,
        &[],
        Ty::INT,
        |d| d.context(user),
    );
    let route = w.define_without_name_here();
    w.route_header(
        route,
        Verb::Get,
        &[("n", Ty::INT, None)],
        Vec::new(),
        Some(show),
    );
    w.body(BodyOwner::Def(route), BodyKind::Route, &[], Ty::STR, |d| {
        d.take(&[("n", Ty::INT)]);
        let n = d.param(0);
        d.call(show, vec![n])
    });
    let made = w.finish();
    let calls = made.calls();
    let expected = [runs(Unit::Body(made.site(site)))];
    assert_eq!(calls.header(made.body(route)), expected);
    let order = Order::of(&calls);
    assert!(!Gaps::of(&calls, &order).contains(made.unit(route)));
}

/// A parameter with a scope and a default runs both.
#[test]
fn a_parameter_may_have_a_scope_and_a_default() {
    let mut w = World::new();
    let note = w.table("Note", &[("title", Ty::STR)]);
    let row = w.row(note);
    let query = w.types().query(row);
    let maybe = w.types().nullable(row);
    let route = w.define_without_name_here();
    let scope = w.p.site(route, SiteKind::Scope(0), w.span);
    let default = w.p.site(route, SiteKind::ParamDefault(0), w.span);
    let params = [("note", maybe, Some(default))];
    w.route_header(route, Verb::Get, &params, Vec::new(), None);
    w.change_route(route, |route| route.params[0].scope = Some(scope));
    let owner = BodyOwner::Site(scope);
    w.body(owner, BodyKind::Scope, &[], query, |d| d.query(note));
    let owner = BodyOwner::Site(default);
    w.body(owner, BodyKind::Default, &[], maybe, |d| {
        let all = d.query(note);
        d.of_value(all, "first", Vec::new(), maybe)
    });
    w.route_body(route, &[("note", maybe)]);
    let made = w.finish();
    let calls = made.calls();
    let header = calls.header(made.body(route));
    has(header, &runs(Unit::Body(made.site(scope))));
    has(header, &runs(Unit::Body(made.site(default))));
}

// ── The order, and what is unknown ─────────────────────────────────────────

/// Each unit that an answer needs is in one group, also a summary that nothing
/// was ever added to: whoever looks it up finds it.
#[test]
fn every_unit_that_is_used_is_in_one_group() {
    let mut w = World::new();
    let thunk = w.thunk(Ty::INT);
    let all = w.types().list(thunk);
    let f = w.function("f", &[("fs", all)], Ty::INT, |d| {
        let all = d.param(0);
        let first = d.first(all);
        d.call_value(first, Vec::new())
    });
    let made = w.finish();
    let calls = made.calls();
    let order = Order::of(&calls);
    let count = |unit| order.groups().flatten().filter(|&&own| own == unit).count();
    let summary = Unit::Values(made.program.types.identity(thunk));
    assert_eq!(count(summary), 1);
    each_use(&calls, made.unit(f), &mut |unit| {
        assert_eq!(count(unit), 1, "{unit:?}")
    });
    assert_eq!(calls.values(made.program.types.identity(thunk)), []);
    assert!(!Gaps::of(&calls, &order).contains(made.unit(f)));
}

/// A pair of functions with calls to each other is one group. It comes after what
/// they use and before who uses them.
#[test]
fn functions_that_call_each_other_are_one_group() {
    let mut w = World::new();
    let (even, odd) = (w.define("even"), w.define("odd"));
    for def in [even, odd] {
        w.signature(def, &[], &[], Ty::INT);
    }
    let first = w.function("first", &[], Ty::INT, |d| d.call(even, Vec::new()));
    let last = w.function("last", &[], Ty::INT, |d| d.int());
    w.body(
        BodyOwner::Def(even),
        BodyKind::Function,
        &[],
        Ty::INT,
        |d| d.call(odd, Vec::new()),
    );
    w.body(BodyOwner::Def(odd), BodyKind::Function, &[], Ty::INT, |d| {
        let (one, _) = {
            let call = d.call(last, Vec::new());
            d.bind("a", call)
        };
        let call = d.call(even, Vec::new());
        d.block(vec![one], Some(call))
    });
    let made = w.finish();
    let calls = made.calls();
    let order = Order::of(&calls);
    let place = |def| {
        let unit = made.unit(def);
        order
            .groups()
            .position(|group| group.contains(&unit))
            .expect("it is in one")
    };
    assert_eq!(place(even), place(odd));
    assert!(place(last) < place(even) && place(even) < place(first));
}

/// An entry that no manifest has, a header that was not understood: whoever
/// asks for more than nothing is told so.
#[test]
fn what_is_not_known_is_a_gap() {
    // An entry of which nothing is said.
    let mut w = World::new();
    let part = w.prelude("coll");
    let entry = w.entry(part, "first", &[], |_, _| (Vec::new(), Ty::INT));
    let f = w.function("f", &[], Ty::INT, |d| {
        d.library(entry, Vec::new(), Vec::new(), Ty::INT)
    });
    let g = w.function("g", &[], Ty::INT, |d| d.call(f, Vec::new()));
    let h = w.function("h", &[], Ty::INT, |d| d.int());
    w.library.clear();
    let made = w.finish();
    let calls = made.calls();
    let gaps = Gaps::of(&calls, &Order::of(&calls));
    let found = [f, g, h].map(|def| gaps.contains(made.unit(def)));
    assert_eq!(found, [true, true, false]);
    assert!(can_wait(&calls, made.unit(f)));

    // A parameter whose type is an error.
    let mut w = World::new();
    let route = w.define_without_name_here();
    w.route_header(
        route,
        Verb::Get,
        &[("n", Ty::ERROR, None)],
        Vec::new(),
        None,
    );
    w.route_body(route, &[]);
    let made = w.finish_unchecked();
    let calls = made.calls();
    let gaps = Gaps::of(&calls, &Order::of(&calls));
    assert!(gaps.contains(made.unit(route)));

    // A pattern in which something is wrong.
    let mut w = World::new();
    let f = w.function("f", &[], Ty::VOID, |d| {
        let (span, value) = (d.w.span, d.int());
        let pat = d.b.pat(Ty::INT, span, PatKind::Error(Vec::new()));
        let ty = None;
        let bound = d.b.stmt(span, StmtKind::Let { pat, ty, value });
        d.block(vec![bound], None)
    });
    let made = w.finish_unchecked();
    let calls = made.calls();
    assert!(Gaps::of(&calls, &Order::of(&calls)).contains(made.unit(f)));

    // A route whose handler nobody has found.
    let mut w = World::new();
    let route = w.define_without_name_here();
    let show = w.function("show", &[], Ty::STR, |d| d.text());
    w.route_header(route, Verb::Get, &[], Vec::new(), Some(show));
    w.change_route(route, |route| {
        route.handler.as_mut().expect("it has one").target = Target::Error;
    });
    w.route_body(route, &[]);
    let made = w.finish_unchecked();
    let calls = made.calls();
    let gaps = Gaps::of(&calls, &Order::of(&calls));
    assert!(gaps.contains(made.unit(route)));
}

/// A place is no node, and an error in it leaves a gap all the same, at its
/// start and at a step of it: in an assignment and in an updating call.
#[test]
fn an_error_in_a_place_leaves_a_gap() {
    let changed = |is_update: bool, root: fn(LocalId) -> PlaceRoot, step_kind: Option<StepKind>| {
        let mut w = World::new();
        let ints = w.types().list(Ty::INT);
        let some = w.types().nullable(Ty::INT);
        let part = w.prelude("lists");
        let pop = w.entry(part, "pop", &[], |_, _| (vec![ints], some));
        let f = w.function("f", &[], Ty::VOID, |d| {
            let one = d.int();
            let list = d.list(vec![one]);
            let (bound, local) = d.variable("xs", list);
            let span = d.w.span;
            let root = root(local);
            let root_ty = match root {
                PlaceRoot::Local(_) => ints,
                PlaceRoot::Error(_) => Ty::ERROR,
            };
            let step = |kind| PlaceStep {
                kind,
                ty: ints,
                span,
            };
            let place = crate::hir::Place {
                root,
                root_ty,
                steps: step_kind.clone().into_iter().map(step).collect(),
                root_span: span,
                span,
            };
            let changed = match is_update {
                true => {
                    let call = Call {
                        callee: Callee::Library {
                            entry: pop,
                            type_args: Vec::new(),
                            job: None,
                            choices: Vec::new(),
                        },
                        args: Vec::new(),
                        defaults: Vec::new(),
                        form: CallForm::Dot,
                        name: span,
                    };
                    let update = d.expr(some, ExprKind::Update { place, call });
                    d.stmt(update)
                }
                false => {
                    let (op, one) = (None, d.int());
                    let value = d.list(vec![one]);
                    d.b.stmt(span, StmtKind::Assign { place, op, value })
                }
            };
            d.block(vec![bound, changed], None)
        });
        let made = w.finish_unchecked();
        let calls = made.calls();
        Gaps::of(&calls, &Order::of(&calls)).contains(made.unit(f))
    };
    for is_update in [false, true] {
        let error = || StepKind::Error(Vec::new());
        let found = [
            changed(is_update, |_| PlaceRoot::Error(Vec::new()), None),
            changed(is_update, PlaceRoot::Local, Some(error())),
            changed(is_update, PlaceRoot::Local, None),
        ];
        assert_eq!(found, [true, true, false], "an updating call: {is_update}");
    }
}

/// An error anywhere in a type that is read from outside leaves a gap, also
/// where nothing is looked for: behind a key and in a function.
#[test]
fn an_error_in_a_type_that_is_read_leaves_a_gap() {
    let mut w = World::new();
    let json = w.prelude("json");
    let decode = w.entry(json, "decode", &["T"], |_, own| (vec![Ty::JSON], own[0]));
    let key = w.types().id(Ty::ERROR);
    let all = [
        ("[error]", w.types().list(Ty::ERROR), true),
        ("id<error>", key, true),
        ("{ id: id<error> }", w.record("Held", &[("id", key)]), true),
        (
            "(error) => void",
            w.types().function(&[Ty::ERROR], Ty::VOID),
            true,
        ),
        ("{ n: int }", w.record("Known", &[("n", Ty::INT)]), false),
    ];
    let all = all.map(|(name, ty, has_error)| {
        let decodes = w.function("f", &[("j", Ty::JSON)], Ty::VOID, |d| {
            let json = d.param(0);
            let value = d.library(decode, vec![ty], vec![json], Ty::VOID);
            d.only(value)
        });
        let route = w.define_without_name_here();
        w.route_header(route, Verb::Post, &[("input", ty, None)], Vec::new(), None);
        w.route_body(route, &[("input", ty)]);
        (name, [decodes, route], has_error)
    });
    let made = w.finish_unchecked();
    let calls = made.calls();
    let gaps = Gaps::of(&calls, &Order::of(&calls));
    for (name, units, has_error) in all {
        let found = units.map(|def| gaps.contains(made.unit(def)));
        assert_eq!(found, [has_error; 2], "{name}");
    }
}

/// Whether a key has to be looked up is asked of its table. Of one that has
/// no contents, since there is an error in them, nobody can say.
#[test]
fn a_key_of_a_table_that_is_not_known_leaves_a_gap() {
    let mut w = World::new();
    let wrong = w.declare(DeclKind::Table, "Wrong", &[]);
    let right = w.table("Right", &[("title", Ty::STR)]);
    let [wrong, right] = [wrong, right].map(|table| {
        let row = w.row(table);
        let key = w.types().id(row);
        let route = w.define_without_name_here();
        w.route_header(route, Verb::Post, &[("key", key, None)], Vec::new(), None);
        w.route_body(route, &[("key", key)]);
        route
    });
    let made = w.finish_unchecked();
    let calls = made.calls();
    let gaps = Gaps::of(&calls, &Order::of(&calls));
    let found = [wrong, right].map(|route| gaps.contains(made.unit(route)));
    assert_eq!(found, [true, false]);
}

/// A program may use the names of the library's types for its own.
#[test]
fn a_type_of_the_program_is_none_of_the_library() {
    let mut w = World::new();
    w.record("Forbidden", &[("n", Ty::INT)]);
    let response = w.response;
    let made = w.finish();
    assert_eq!(library_def(&made.program, "Forbidden"), None);
    assert_eq!(library_def(&made.program, "Response"), Some(response));
}

/// Rules know an entry of the library by its part and its name together, since
/// two parts may have one of the same name.
#[test]
fn names_of_the_library_belong_to_a_part() {
    let mut w = World::new();
    let all = [
        ("held", "after_commit", Some(Known::AfterCommit)),
        ("sockets", "fold", Some(Known::Fold)),
        ("coll", "fold", None),
        ("stream", "stream", Some(Known::Stream)),
        ("coll", "map", None),
    ];
    for (part, name, known) in all {
        let part = w.prelude(part);
        let entry = EntryRef {
            part,
            name: w.p.name(name),
            overload: 0,
        };
        assert_eq!(Known::of(w.p.types(), entry), known, "{name}");
    }
}
