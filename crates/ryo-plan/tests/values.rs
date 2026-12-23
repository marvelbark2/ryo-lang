//! One value of every kind, built by hand and read through the getters. What
//! is asserted is what the source of the example says.

use ryo_plan::client::{ClientAnswer, SentAs};
use ryo_plan::codec::{Check, Limit, Number, Presence, Shape};
use ryo_plan::common::{Content, DefaultValue, Isolation, Setting, Ty, Verb};
use ryo_plan::examples::names::{
    constants, contexts, functions, lets, literals, patterns, tables, types,
};
use ryo_plan::examples::nursery;
use ryo_plan::id::{PlanId, StatementId, TypeId};
use ryo_plan::literal::{SqlPiece, SqlTerminal};
use ryo_plan::markup::{AttributeKind, Escape, HoleValue, MarkupPiece};
use ryo_plan::route::{Guard, ResultRow, Segment, Source};
use ryo_plan::statement::{Answer, Clause, ColumnType, Piece, RowError, RowNode, Value, When};
use ryo_plan::table::{ObjectKind, OnDelete, StoredDefault, TableKey};
use ryo_plan::work::Every;
use ryo_plan::{Plan, PlanKind};

/// `get "/api/beds/{bed}/trees"`.
#[test]
fn a_route_that_answers_with_a_page() {
    let n = nursery();
    let route = n.plans.route(n.trees).unwrap();
    assert_eq!(route.verb, Verb::Get);
    assert!(route.safe && !route.transaction && !route.idempotent);
    let endpoint = &route.endpoint;
    let literal = |s: &str| Segment::Literal(s.into());
    let path = [
        literal("api"),
        literal("beds"),
        Segment::Param(0),
        literal("trees"),
    ];
    assert_eq!(*endpoint.path, path);
    assert_eq!(endpoint.timeout, Setting::Known(5_000_000));
    assert_eq!(*endpoint.guards, [Guard::Context(contexts::GROWER)]);
    let limit = endpoint.rate_limit.as_ref().unwrap();
    assert!(limit.keyed);
    assert_eq!((&*limit.scope, limit.value), ("group /api", lets::API_RATE));

    let [bed, wanted] = &*endpoint.inputs else {
        panic!("two inputs");
    };
    let Source::PathRow(lookup) = &bed.source else {
        panic!("a row of the path");
    };
    assert_eq!(lookup.rows.table, tables::BED);
    let key = n.plans.codec(lookup.key).unwrap().root().unwrap();
    assert_eq!(key.shape, Shape::Id(tables::BED));
    let Source::QueryRecord(codec) = wanted.source else {
        panic!("a record of the query string");
    };
    assert_eq!(endpoint.ids[0].table, tables::SPECIES);

    let codec = n.plans.codec(codec).unwrap();
    let Shape::Record(fields) = &codec.root().unwrap().shape else {
        panic!("a record");
    };
    let node = |field: usize| &codec.nodes[fields[field].node as usize];
    let names: Vec<&str> = fields.iter().map(|f| &*f.name).collect();
    assert_eq!(names, ["stage", "species", "size", "after"]);
    assert_eq!(node(0).ty, Ty::nullable(types::STAGE));
    assert_eq!(node(1).ty, Ty::nullable(types::SPECIES_ID));
    assert_eq!(node(3).ty, Ty::nullable(TypeId::STR));
    let from_1_to_100 = Limit::Range {
        low: Some(Number::Int(1)),
        high: Some(Number::Int(100)),
        below: false,
    };
    assert_eq!(*node(2).checks, [Check::Limit(from_1_to_100)]);
    let size = DefaultValue::Constant(constants::SIZE);
    assert_eq!(fields[2].presence, Presence::Default(size));

    let ResultRow::Data(page) = n.plans.result(route.results[0]).unwrap().row else {
        panic!("data");
    };
    let page = n.plans.codec(page).unwrap().root().unwrap();
    assert_eq!(page.ty, Ty::of(types::TREE_PAGE));
}

/// Its statement: a page of rows in order, each with a row of another table and
/// a count, and with two conditions that may be left out.
#[test]
fn a_statement_for_a_page() {
    let n = nursery();
    let statement = n.plans.statement(n.tree_page).unwrap();
    let [step] = &*statement.steps else {
        panic!("one step");
    };
    let whens: Vec<When> = step.fragments.iter().map(|f| f.when).collect();
    let given = |operand| When::If { operand, is: true };
    let expected = [
        When::Always,
        When::Enforced,
        When::Always,
        given(1),
        given(3),
        When::Enforced,
        When::Past,
        When::Always,
    ];
    assert_eq!(whens, expected);
    let Answer::Page { after, size, order } = &statement.answer else {
        panic!("a page");
    };
    assert_eq!(
        statement.signature.params[*after as usize],
        Ty::nullable(TypeId::STR)
    );
    assert_eq!(
        statement.signature.params[*size as usize],
        Ty::of(TypeId::INT)
    );
    assert_eq!(&*order.text, "Tree.planted desc, Tree.id");
    let kinds: Vec<ColumnType> = order.keys.iter().map(|(_, s)| s.column).collect();
    assert_eq!(kinds, [ColumnType::Date, ColumnType::Uuid]);
    assert!(step.parameters.iter().any(|p| p.value == Value::PageSize));
    assert!(statement.signature.waits);
    let read: Vec<_> = statement
        .tables
        .iter()
        .map(|a| (a.table, a.write))
        .collect();
    let all = [tables::BED, tables::PRUNING, tables::SPECIES, tables::TREE];
    assert_eq!(read, all.map(|t| (t, false)));
    // The row of the other table has to be there, and this caller has to be
    // allowed to read it. The column that says so is no part of a row.
    let [refusal] = &*step.refusals else {
        panic!("one refusal");
    };
    assert_eq!(refusal.error, RowError::Forbidden);
    let mut columns = step.rows.iter().filter_map(|r| match r {
        RowNode::Column { column, .. } => Some(*column),
        _ => None,
    });
    assert!(columns.all(|c| c != refusal.column));
    assert!(n.plans.table(tables::SPECIES).unwrap().policies.read);
}

/// `get "/echo/{said...}"`: the rest of a path whose type has bounds.
#[test]
fn a_route_with_the_rest_of_a_path() {
    let n = nursery();
    let route = n.plans.route(n.echo).unwrap();
    let path = [Segment::Literal("echo".into()), Segment::Rest(0)];
    assert_eq!(*route.endpoint.path, path);
    let Source::Path(said) = route.endpoint.inputs[0].source else {
        panic!("a value of the path");
    };
    let bounds = Limit::Count {
        low: 1,
        high: Some(80),
    };
    let said = n.plans.codec(said).unwrap().root().unwrap();
    assert_eq!(
        (said.ty, &*said.checks),
        (Ty::of(TypeId::STR), &[Check::Limit(bounds)][..])
    );
}

/// `get "/office/beds/{bed}"`.
#[test]
fn a_route_that_answers_with_a_document() {
    let n = nursery();
    let route = n.plans.route(n.bed_page).unwrap();
    let guards = [
        Guard::Require(functions::ONLY_THE_CHIEF),
        Guard::Context(contexts::GROWER),
    ];
    assert_eq!(*route.endpoint.guards, guards);
    assert_eq!(route.error_page, Some(functions::OOPS));
    assert_eq!(*route.middleware, [functions::TIMED]);
    let result = n.plans.result(route.results[0]).unwrap();
    assert_eq!(result.row, ResultRow::Html);
    assert_eq!(*result.signature.results, [Ty::of(types::RESPONSE)]);

    let names = n.plans.statement(n.tree_names).unwrap();
    assert_eq!(names.answer, Answer::Rows);

    let page = n.plans.markup(n.page).unwrap();
    assert!(page.document && !page.signature.waits);
    let kinds = page.pieces.iter().filter_map(|p| match p {
        MarkupPiece::Attribute { kind, value, .. } => Some((*kind, value.clone())),
        _ => None,
    });
    let expected = [
        (
            AttributeKind::Address,
            HoleValue::Asset("office.css".into()),
        ),
        (AttributeKind::Class, HoleValue::Operand(1)),
        (AttributeKind::Flag, HoleValue::Operand(2)),
        (AttributeKind::Address, HoleValue::Operand(3)),
    ];
    assert_eq!(kinds.collect::<Vec<_>>(), expected);
    let deferred = page.pieces.iter().filter_map(|p| match p {
        MarkupPiece::Deferred { name, fallback, .. } => Some((&**name, fallback.is_some())),
        _ => None,
    });
    let deferred: Vec<_> = deferred.collect();
    assert_eq!(deferred, [("Growing", false), ("Keeping", true)]);
}

/// `post "/office/beds/{bed}"`, whose form comes back if it is not right.
#[test]
fn a_route_with_a_form() {
    let n = nursery();
    let route = n.plans.route(n.rename).unwrap();
    let invalid = route.invalid.as_ref().unwrap();
    assert_eq!(invalid.page, functions::NAME_FORM);
    let names = invalid
        .inputs
        .iter()
        .map(|i| &*route.endpoint.inputs[*i as usize].name);
    assert_eq!(names.collect::<Vec<_>>(), ["bed", "naming"]);
    assert!(route.transaction && !route.safe);
    let renamed = n.plans.statement(n.renamed).unwrap();
    let refusal = &renamed.steps[0].refusals[0];
    assert_eq!(refusal.error, RowError::NotFound(tables::BED));
}

/// `post "/orders"`.
#[test]
fn a_public_route_that_changes_something() {
    let n = nursery();
    let route = n.plans.route(n.order).unwrap();
    assert_eq!(route.verb, Verb::Post);
    assert!(route.idempotent && !route.transaction && !route.safe);
    let limit = route.endpoint.rate_limit.as_ref().unwrap();
    assert!(!limit.keyed);
    assert_eq!(*route.results, n.order_results);
    let rows = n.order_results.map(|r| n.plans.result(r).unwrap().row);
    assert!(rows.iter().all(|r| matches!(r, ResultRow::Data(_))));

    let Source::Body(body) = route.endpoint.inputs[0].source else {
        panic!("a body");
    };
    let body = n.plans.codec(body).unwrap();
    let checks: Vec<_> = body.nodes.iter().flat_map(|n| &n.checks).collect();
    assert!(checks.contains(&&Check::Pattern(patterns::EMAIL)));
    let twenty = Limit::Count {
        low: 1,
        high: Some(20),
    };
    assert!(checks.contains(&&Check::Limit(twenty)));
    let last = body.root().unwrap().checks.last();
    let Some(Check::Require { test, message }) = last else {
        panic!("a condition on the whole");
    };
    assert_eq!(*test, functions::SAYS_WHERE);
    assert!(!message.is_empty());
}

/// What the results become that no route above has.
#[test]
fn results_of_the_other_sorts() {
    let n = nursery();
    let labels = n.plans.result(n.labels_result).unwrap();
    // Each text is an item of data, so it is sent as JSON.
    let ResultRow::Stream(Content::Json(label)) = labels.row else {
        panic!("a stream of JSON");
    };
    let label = n.plans.codec(label).unwrap().root().unwrap();
    assert_eq!(label.ty, Ty::of(TypeId::STR));
    let felled = n.plans.result(n.felled_result).unwrap();
    assert_eq!(felled.row, ResultRow::Empty);
    assert!(felled.signature.params.is_empty());
}

#[test]
fn a_socket_route() {
    let n = nursery();
    let socket = n.plans.socket(n.live).unwrap();
    assert_eq!(socket.body, functions::LIVE);
    assert_eq!(socket.endpoint.max_body, Setting::Known(4096));
    assert_eq!(socket.endpoint.cors, Some(lets::LIVE_CORS));
    assert_eq!(socket.endpoint.inputs[1].source, Source::Connection);
    let says = |content| {
        let Content::Json(codec) = content else {
            panic!("JSON");
        };
        n.plans.codec(codec).unwrap().root().unwrap().ty.id
    };
    assert_eq!(says(socket.incoming), types::SAY);
    assert_eq!(says(socket.outgoing), types::TOLD);
    assert_eq!(socket.message_ids[0].table, tables::TREE);
    // The guard is asked for every message, the bed only once.
    let many = |id: StatementId| {
        let mut all = socket.endpoint.statements.iter();
        all.find(|u| u.plan == id.into()).unwrap().many
    };
    let of = [n.find_bed, n.find_grower, n.find_trees].map(many);
    assert_eq!(of, [false, true, true]);
}

#[test]
fn an_error_page() {
    let n = nursery();
    let page = n.plans.error_page(n.error_page).unwrap();
    assert_eq!(*page.path, ["office".into()]);
    assert_eq!(page.page, functions::OOPS);
}

/// `Branch` is made of branches, and no walk over its nodes goes in circles.
#[test]
fn a_program_that_names_itself() {
    let n = nursery();
    let branch = n.plans.codec(n.branch).unwrap();
    let own = branch
        .nodes
        .iter()
        .position(|x| x.shape == Shape::Program(n.branch));
    let own = own.unwrap() as u32;
    assert!(branch.nodes.iter().any(|x| x.shape == Shape::List(own)));
    let root = branch.root().unwrap();
    assert!(matches!(root.shape, Shape::Record(_)));
    assert_eq!(root.ty, branch.nodes[own as usize].ty);
}

#[test]
fn an_error() {
    let n = nursery();
    let error = &n.plans.codec(n.sold_out).unwrap().root().unwrap().shape;
    let Shape::Error {
        name,
        status,
        fields,
    } = error
    else {
        panic!("an error");
    };
    assert_eq!((&**name, *status, fields.len()), ("SoldOut", 409, 1));
}

/// The beds with their trees: the second step reads those of all beds.
#[test]
fn a_statement_with_a_further_step() {
    let n = nursery();
    let statement = n.plans.statement(n.overview).unwrap();
    let [beds, trees] = &*statement.steps else {
        panic!("two steps");
    };
    assert!(beds.rows.contains(&RowNode::Rows {
        ty: types::TREE_LABELS.into(),
        step: 1,
        parent: 0,
        child: 0,
    }));
    let keys = &trees.parameters[0];
    assert_eq!(keys.value, Value::Keys { step: 0, column: 0 });
    assert!(keys.stored.array);
    let mut rows = beds.rows.iter();
    assert!(rows.any(|r| matches!(r, RowNode::Record { ty, present: Some(_), .. } if ty.nullable)));
}

/// Whoever sends the policy of a tree looks a bed up by its key, and says so.
#[test]
fn indexes_that_a_policy_uses() {
    let n = nursery();
    let mut seen = 0;
    for (id, plan) in n.plans.iter() {
        let Plan::Statement(p) = plan else {
            continue;
        };
        let pieces = p.steps.iter().flat_map(|s| &s.fragments);
        let pieces = pieces.filter(|f| f.when == When::Enforced);
        let mut pieces = pieces.flat_map(|f| &f.pieces);
        if pieces.any(|p| matches!(p, Piece::Sql(s) if s.contains("from bed "))) {
            assert!(p.indexes.contains(&"bed_pkey".into()), "{id}");
            seen += 1;
        }
    }
    assert_eq!(seen, 6);
}

fn clauses(pieces: &[Piece]) -> Vec<Clause> {
    let clauses = pieces.iter().filter_map(|p| match p {
        Piece::Splice { clause, .. } => Some(*clause),
        _ => None,
    });
    clauses.collect()
}

#[test]
fn a_chain_of_two_parts() {
    let n = nursery();
    let first = n.plans.part(n.prunings_since).unwrap();
    assert_eq!(first.base, None);
    assert!(!first.select.is_empty() && !first.from.is_empty());
    let keys: Vec<&str> = first.keys.iter().map(|k| &*k.name).collect();
    assert_eq!(keys, ["Pruning.day desc", "Pruning.id"]);
    assert_eq!(first.tables[0].table, tables::PRUNING);

    let second = n.plans.part(n.prunings_of_a_bed).unwrap();
    let base = second.base.unwrap() as usize;
    assert_eq!(second.signature.params[base], first.signature.results[0]);
    assert_eq!(second.needs.len(), 1);
    assert!(second.select.is_empty() && second.keys.is_empty());

    let page = n.plans.statement(n.pruning_page).unwrap();
    let pieces: Vec<Piece> = page.steps[0]
        .fragments
        .iter()
        .flat_map(|f| f.pieces.to_vec())
        .collect();
    let spliced = [
        Clause::Select,
        Clause::From,
        Clause::Where,
        Clause::Past,
        Clause::Order,
    ];
    assert_eq!(clauses(&pieces), spliced);
    assert!(page.steps[0].rows.is_empty());
    let Answer::Page { order, .. } = &page.answer else {
        panic!("a page");
    };
    assert!(order.keys.is_empty());
}

#[test]
fn an_sql_value() {
    let n = nursery();
    let since = n.plans.part(n.since).unwrap();
    assert_eq!(since.from.len(), 1);
    assert_eq!(since.parameters[0].stored.column, ColumnType::Date);
    assert!(since.select.is_empty() && since.keys.is_empty());
    assert!(n.plans.part(n.since_ever).unwrap().from.is_empty());
    assert!(n.plans.part(n.recent).unwrap().parameters.is_empty());
}

#[test]
fn statements_that_change_rows() {
    let n = nursery();
    let fell = n.plans.statement(n.fell).unwrap();
    let errors: Vec<_> = fell.steps[0].refusals.iter().map(|r| &r.error).collect();
    let expected = [&RowError::NotFound(tables::TREE), &RowError::Forbidden];
    assert_eq!(errors, expected);
    assert_eq!(fell.answer, Answer::Done);
    let written = fell.steps[0]
        .parameters
        .iter()
        .filter_map(|p| p.field.as_deref());
    assert_eq!(written.collect::<Vec<_>>(), ["height"]);

    let forget = n.plans.statement(n.forget).unwrap();
    let pieces = &forget.steps[0].fragments[0].pieces;
    assert!(clauses(pieces).contains(&Clause::Unlimited));
    assert!(clauses(pieces).contains(&Clause::Needs));
    assert_eq!(forget.answer, Answer::Value);

    let lines = n.plans.statement(n.insert_lines).unwrap();
    let mut parameters = lines.steps[0].parameters.iter();
    assert!(parameters.all(|p| p.stored.array && matches!(p.value, Value::Field { .. })));
    let purchase = n.plans.statement(n.insert_purchase).unwrap();
    assert_eq!(purchase.answer, Answer::One(None));

    for statement in [fell, forget, lines, purchase] {
        let changed = statement.tables.iter().filter(|a| a.write);
        assert_eq!(changed.count(), 1);
    }
}

#[test]
fn statements_that_run_a_literal() {
    let n = nursery();
    let growth = n.plans.statement(n.growth).unwrap();
    assert_eq!(growth.literal, Some(literals::GROWTH));
    let literal = n.plans.literal(literals::GROWTH).unwrap();
    assert_eq!(literal.terminal, SqlTerminal::All);
    let columns: Vec<(&str, bool)> = literal
        .columns
        .iter()
        .map(|c| (&*c.name, c.ty.nullable))
        .collect();
    assert_eq!(
        columns,
        [("stage", false), ("trees", false), ("mean", true)]
    );
    assert!(literal.columns.iter().all(|c| c.required));
    assert!(literal.pieces.contains(&SqlPiece::Splice(None)));
    // It reads a table that has a policy.
    assert!(literal.sudo);

    let recent = n.plans.literal(literals::RECENT_TREES).unwrap();
    assert!(
        recent
            .pieces
            .contains(&SqlPiece::Splice(Some(literals::RECENT)))
    );
    assert_eq!(recent.terminal, SqlTerminal::Scalar);
    assert!(recent.sudo);

    let forget = n.plans.statement(n.forget_all).unwrap();
    let on = forget.on.unwrap() as usize;
    assert_eq!(forget.signature.params[on], Ty::of(types::DATABASE));
    let literal = n.plans.literal(forget.literal.unwrap()).unwrap();
    assert!(literal.sudo && literal.parameters[0].array);
    assert_eq!(literal.database.as_deref(), Some("archive"));
}

#[test]
fn markup_of_the_other_sorts() {
    let n = nursery();
    let line = n.plans.markup(n.tree_line).unwrap();
    let mut kinds = line.pieces.iter().filter_map(|p| match p {
        MarkupPiece::Attribute { kind, .. } => Some(*kind),
        _ => None,
    });
    assert!(kinds.any(|k| k == AttributeKind::Action(Verb::Delete)));
    let tag = n.plans.markup(n.price_tag).unwrap();
    let holes = tag.pieces.iter().filter_map(|p| match p {
        MarkupPiece::Content { escape, scale, .. } => Some((*escape, *scale)),
        _ => None,
    });
    let holes: Vec<_> = holes.collect();
    assert_eq!(holes, [(Escape::Text, Some(2)), (Escape::Raw, None)]);
    assert_eq!(n.plans.markup(n.fallback).unwrap().pieces.len(), 1);
}

#[test]
fn client_functions_and_env() {
    let n = nursery();
    let quote = n.plans.client(n.quote).unwrap();
    assert_eq!((&*quote.client, &*quote.function), ("carrier", "quote"));
    let to = |id| {
        let sent = n.plans.client(id).unwrap().sent.iter();
        sent.map(|s| s.to).collect::<Vec<_>>()
    };
    assert_eq!(to(n.quote), [SentAs::Path, SentAs::Query]);
    assert_eq!(to(n.book), [SentAs::Body]);
    assert_eq!(to(n.track), [SentAs::Fields]);
    assert_eq!(quote.timeout, Setting::Known(3_000_000));
    assert_eq!(quote.retries, Setting::Known(2));
    assert!(matches!(
        quote.answer,
        ClientAnswer::Value(Content::Json(_))
    ));
    assert!(quote.signature.results[0].nullable);
    // What the other side answers is checked, so its bounds are there.
    let ClientAnswer::Value(Content::Json(answer)) = quote.answer else {
        panic!("a value");
    };
    let from_0 = Limit::Range {
        low: Some(Number::Decimal(0)),
        high: None,
        below: false,
    };
    let price = &n.plans.codec(answer).unwrap().nodes[0];
    let checks = [Check::Limit(from_0), Check::Limit(Limit::Scale(2))];
    assert_eq!(*price.checks, checks);
    let book = n.plans.client(n.book).unwrap();
    assert!(book.idempotent && book.answer == ClientAnswer::Nothing);
    let track = n.plans.client(n.track).unwrap();
    assert!(matches!(track.answer, ClientAnswer::Stream(_)));

    let url = n.plans.env(n.carrier_url).unwrap();
    assert_eq!((&*url.name, &*url.reader), ("CARRIER_URL", "carrier.base"));
    let carrier = DefaultValue::Constant(constants::CARRIER);
    assert_eq!(url.default, Some(carrier));
    assert_eq!(
        (&*url.shape, &*url.signature.results),
        ("Url", &[types::URL.into()][..])
    );
    let address = n.plans.codec(url.codec).unwrap().root().unwrap();
    assert_eq!(address.ty, Ty::of(types::URL));
    let key = n.plans.env(n.carrier_key).unwrap();
    assert_eq!(key.default, None);
    assert_eq!(*key.signature.results, [Ty::of(TypeId::SECRET)]);
}

#[test]
fn jobs_and_when_they_run() {
    let n = nursery();
    let confirm = n.plans.job_plan(n.confirm).unwrap();
    let options = &confirm.options;
    assert_eq!(options.retries, Setting::Known(5));
    assert_eq!(options.backoff, Setting::Known(30_000_000));
    assert_eq!(options.timeout, Setting::Known(60_000_000));
    assert_eq!(options.unique, Some(Setting::Known(3_600_000_000)));
    assert_eq!(options.concurrency, Some(Setting::Known(4)));
    assert_eq!(options.queue, Setting::Known("mail".into()));
    assert_eq!(options.isolation, Setting::Known(Isolation::Serializable));
    let arguments = n.plans.codec(confirm.arguments).unwrap();
    let Shape::Record(fields) = &arguments.root().unwrap().shape else {
        panic!("a record");
    };
    assert_eq!(fields.len(), 2);

    let [hourly, times, paused] = n.schedules.map(|s| n.plans.schedule(s).unwrap());
    assert_eq!(
        (hourly.job, hourly.every),
        (n.tally, Every::Interval(3_600_000_000))
    );
    assert_eq!(
        (paused.job, paused.every),
        (n.water, Every::Startup(lets::PAUSE))
    );
    assert_eq!(times.job, n.sweep);
    // `*/15 5-20 1-7 3-10 1`
    let Every::Cron(cron) = times.every else {
        panic!("times");
    };
    let set = |bits: u64| (0..64).filter(|n| bits >> n & 1 == 1).collect::<Vec<u32>>();
    assert_eq!(set(cron.minutes), [0, 15, 30, 45]);
    assert_eq!(set(cron.hours.into()), (5..=20).collect::<Vec<_>>());
    assert_eq!(set(cron.days.into()), (1..=7).collect::<Vec<_>>());
    assert_eq!(set(cron.months.into()), (3..=10).collect::<Vec<_>>());
    assert_eq!(set(cron.weekdays.into()), [1]);
    assert!(cron.either_day);
}

#[test]
fn events_and_topics() {
    let n = nursery();
    let event = n.plans.event(n.measured).unwrap();
    assert_eq!(&*event.name, "orders.Measured");
    for handler in [n.on_measured, n.tallied, n.seen] {
        assert_eq!(n.plans.handler_plan(handler).unwrap().event, n.measured);
    }
    let news = n.plans.topic(n.news).unwrap();
    assert_eq!((&*news.name, news.value), ("news", lets::NEWS));
    assert!(news.key.is_some());
    assert_eq!(n.plans.topic(n.weather).unwrap().key, None);
}

#[test]
fn tables_with_each_sort_of_object() {
    let n = nursery();
    let tree = n.plans.table(tables::TREE).unwrap();
    assert_eq!((&*tree.name, &*tree.stored), ("Tree", "tree"));
    assert_eq!(tree.key, TableKey::Generated);
    assert!(tree.policies.read && !tree.policies.create);
    let bed = &tree.columns[1];
    assert_eq!((&*bed.name, &*bed.stored), ("bed", "bed_id"));
    assert_eq!(bed.references, Some(tables::BED));
    let stage = &tree.columns[4];
    assert_eq!(
        stage.default,
        Some(StoredDefault::Constant("seedling".into()))
    );
    assert_eq!(stage.cases.len(), 4);
    let has = |is: fn(&ObjectKind) -> bool| tree.objects.iter().any(|o| is(&o.kind));
    assert!(has(|k| matches!(k, ObjectKind::PrimaryKey)));
    assert!(has(|k| matches!(k, ObjectKind::Unique)));
    assert!(has(|k| matches!(k, ObjectKind::Foreign { .. })));
    assert!(has(|k| matches!(k, ObjectKind::Index { automatic: true })));
    assert!(has(|k| matches!(k, ObjectKind::Index { automatic: false })));
    assert!(has(|k| matches!(k, ObjectKind::Cases)));
    assert!(has(|k| matches!(k, ObjectKind::Refined(_))));
    assert!(has(|k| matches!(k, ObjectKind::Require { number: 1, .. })));
    let grower = n.plans.table(tables::GROWER).unwrap();
    assert_eq!(grower.key, TableKey::Declared(0));
    assert_eq!(&*grower.stored, "growers");

    let objects = n.plans.tables().iter().flat_map(|t| &t.objects);
    let deletes: Vec<OnDelete> = objects
        .filter_map(|o| match o.kind {
            ObjectKind::Foreign { delete, .. } => Some(delete),
            _ => None,
        })
        .collect();
    for delete in [OnDelete::Cascade, OnDelete::SetNull, OnDelete::Restrict] {
        assert!(deletes.contains(&delete), "{delete:?}");
    }
}

/// A getter gives a plan of its kind only, and nothing for an id that is not
/// there.
#[test]
fn a_getter_is_for_its_kind() {
    let n = nursery();
    let mut kinds = Vec::new();
    for (id, plan) in n.plans.iter() {
        kinds.push(plan.kind());
        let is = |kind| plan.kind() == kind;
        assert_eq!(n.plans.get(id), Some(plan));
        let p = &n.plans;
        use ryo_plan::id::*;
        assert_eq!(p.codec(CodecId(id.0)).is_some(), is(PlanKind::Codec));
        assert_eq!(p.route(RouteId(id.0)).is_some(), is(PlanKind::Route));
        assert_eq!(p.socket(SocketId(id.0)).is_some(), is(PlanKind::Socket));
        assert_eq!(p.result(ResultId(id.0)).is_some(), is(PlanKind::Result));
        assert_eq!(
            p.statement(StatementId(id.0)).is_some(),
            is(PlanKind::Statement)
        );
        assert_eq!(p.part(PartId(id.0)).is_some(), is(PlanKind::Part));
        assert_eq!(p.markup(MarkupId(id.0)).is_some(), is(PlanKind::Markup));
        assert_eq!(p.env(EnvId(id.0)).is_some(), is(PlanKind::Env));
        assert_eq!(p.client(ClientId(id.0)).is_some(), is(PlanKind::Client));
        assert_eq!(p.job_plan(JobId(id.0)).is_some(), is(PlanKind::Job));
        assert_eq!(
            p.handler_plan(HandlerPlanId(id.0)).is_some(),
            is(PlanKind::Handler)
        );
        assert_eq!(
            p.schedule(ScheduleId(id.0)).is_some(),
            is(PlanKind::Schedule)
        );
        assert_eq!(p.event(EventId(id.0)).is_some(), is(PlanKind::Event));
        assert_eq!(p.topic(TopicId(id.0)).is_some(), is(PlanKind::Topic));
        assert_eq!(
            p.error_page(ErrorPageId(id.0)).is_some(),
            is(PlanKind::ErrorPage)
        );
    }
    kinds.sort();
    kinds.dedup();
    assert_eq!(kinds, PlanKind::ALL, "one of each kind");
    assert_eq!(n.plans.get(PlanId(n.plans.len() as u32)), None);
}

/// The numbers under which kinds are stored.
#[test]
fn the_numbers_of_the_kinds() {
    let names = [
        "codec",
        "route",
        "socket",
        "result",
        "statement",
        "part",
        "markup",
        "env",
        "client",
        "job",
        "handler",
        "schedule",
        "event",
        "topic",
        "error page",
    ];
    assert_eq!(PlanKind::ALL.len(), names.len());
    for (n, name) in (1u32..).zip(names) {
        let kind = PlanKind::from_number(n).unwrap();
        assert_eq!((kind as u32, kind.name()), (n, name));
        assert_eq!(kind.is_run(), (4..=9).contains(&n));
    }
    assert_eq!(PlanKind::from_number(0), None);
    assert_eq!(PlanKind::from_number(16), None);
}

/// A plan whose id is needed before it is known.
#[test]
fn reserving_an_id() {
    let mut plans = nursery().plans;
    let twin = plans.codec(nursery().branch).unwrap().clone();
    let id = plans.reserve::<ryo_plan::codec::CodecPlan>();
    let next = plans.add(twin.clone());
    assert_eq!(next.0, id.0 + 1);
    assert_eq!(plans.codec(id), None);
    assert_eq!(plans.undefined(), Some(id.into()));
    assert_eq!(plans.iter().count(), plans.len() - 1);
    plans.define(id, twin.clone());
    assert_eq!(plans.codec(id), Some(&twin));
    assert_eq!(plans.undefined(), None);
    assert!(matches!(plans.get(id), Some(Plan::Codec(_))));
}

/// A plan that is there stays what it is, in every build.
#[test]
#[should_panic(expected = "p1 is not reserved")]
fn defining_what_is_not_reserved() {
    let mut plans = nursery().plans;
    let twin = plans.statement(nursery().find_bed).unwrap().clone();
    assert_eq!(nursery().find_bed, StatementId(1));
    plans.define(StatementId(1), twin);
}
