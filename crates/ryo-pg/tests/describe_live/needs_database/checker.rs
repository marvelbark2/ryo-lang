//! Every shape of plan, and that nothing is run.

use std::fmt::Write as _;
use std::time::Instant;

use ryo_pg::api::Flight;
use ryo_pg::conn::Conn;
use ryo_pg::describe::{Checked, Checker, Operation, PlanError, QueryPlan};
use ryo_pg::notify::{Event, Listener, Options};

use crate::support::{Place, connector, run, soon, value, version};
use crate::{code, statement};

/// Tables of every kind. `log` is where whatever should not run would leave a
/// row.
const TABLES: &[&str] = &[
    "CREATE TABLE a (id bigint PRIMARY KEY, n bigint)",
    "CREATE TABLE b (id bigint PRIMARY KEY, n bigint)",
    "INSERT INTO a SELECT n, n FROM generate_series(1, 100) AS n",
    "INSERT INTO b SELECT n, n FROM generate_series(1, 100) AS n",
    "CREATE TABLE log (n bigint)",
    "CREATE VIEW v AS SELECT a.id, b.n FROM a JOIN b USING (id)",
    "CREATE MATERIALIZED VIEW m AS SELECT id FROM a",
    "CREATE TABLE part (id bigint, n bigint) PARTITION BY RANGE (id)",
    "CREATE TABLE part_1 PARTITION OF part FOR VALUES FROM (0) TO (10)",
    "CREATE TABLE part_2 PARTITION OF part FOR VALUES FROM (10) TO (20)",
    "CREATE TABLE parent (id bigint, n bigint)",
    "CREATE TABLE child () INHERITS (parent)",
    "CREATE TABLE ruled (n bigint)",
    "CREATE RULE r1 AS ON INSERT TO ruled DO ALSO INSERT INTO log VALUES (new.n)",
    "CREATE RULE r2 AS ON INSERT TO ruled DO ALSO NOTIFY nobody",
    "CREATE TABLE quiet (n bigint)",
    "CREATE RULE r AS ON INSERT TO quiet DO INSTEAD NOTHING",
];

struct Shape {
    sql: &'static str,
    reads: &'static [&'static str],
    writes: &'static [(Operation, &'static str)],
    commands: &'static [&'static str],
    plans: usize,
    only_reads: bool,
}

const fn reads(sql: &'static str, reads: &'static [&'static str]) -> Shape {
    Shape {
        sql,
        reads,
        writes: &[],
        commands: &[],
        plans: 1,
        only_reads: true,
    }
}

const fn writes(
    sql: &'static str,
    writes: &'static [(Operation, &'static str)],
    reads: &'static [&'static str],
) -> Shape {
    Shape {
        sql,
        reads,
        writes,
        commands: &[],
        plans: 1,
        only_reads: false,
    }
}

/// Shows the plan of a query and is none.
const fn hides(sql: &'static str, reads: &'static [&'static str]) -> Shape {
    Shape {
        sql,
        reads,
        writes: &[],
        commands: &[],
        plans: 1,
        only_reads: false,
    }
}

const fn command(sql: &'static str) -> Shape {
    Shape {
        sql,
        reads: &[],
        writes: &[],
        commands: &["Utility Statement"],
        plans: 0,
        only_reads: false,
    }
}

use Operation::{Delete, Insert, Merge, Update};

/// The names stand without the schema and are sorted.
const SHAPES: &[Shape] = &[
    reads("SELECT 1", &[]),
    reads("VALUES (1), (2)", &[]),
    reads("SELECT * FROM @.a WHERE id = $1", &["a"]),
    reads("SELECT * FROM @.a WHERE id = $1 AND n < $2", &["a"]),
    reads("SELECT (SELECT max(n) FROM @.b) FROM @.a", &["a", "b"]),
    reads(
        "WITH w AS MATERIALIZED (SELECT * FROM @.b) SELECT * FROM w JOIN @.a USING (id)",
        &["a", "b"],
    ),
    reads(
        "SELECT id FROM @.a UNION ALL SELECT id FROM @.b",
        &["a", "b"],
    ),
    // A view is what is below it, a materialized one is itself.
    reads("SELECT * FROM @.v", &["a", "b"]),
    reads("SELECT * FROM @.m", &["m"]),
    // The partitions and not the table, and those too that a value excludes.
    reads("SELECT * FROM @.part WHERE id = $1", &["part_1", "part_2"]),
    reads("SELECT * FROM @.part WHERE id = 5", &["part_1", "part_2"]),
    reads("SELECT * FROM @.parent", &["child", "parent"]),
    writes("INSERT INTO @.a VALUES ($1, $2)", &[(Insert, "a")], &[]),
    writes(
        "INSERT INTO @.a VALUES ($1, $2) RETURNING id",
        &[(Insert, "a")],
        &[],
    ),
    writes(
        "INSERT INTO @.a SELECT * FROM @.b",
        &[(Insert, "a")],
        &["b"],
    ),
    writes(
        "INSERT INTO @.a VALUES (1, 1) ON CONFLICT (id) DO UPDATE SET n = excluded.n",
        &[(Insert, "a")],
        &[],
    ),
    writes(
        "UPDATE @.a SET n = $1 WHERE id = $2",
        &[(Update, "a")],
        &["a"],
    ),
    writes(
        "DELETE FROM @.a USING @.b WHERE a.id = b.id",
        &[(Delete, "a")],
        &["a", "b"],
    ),
    writes(
        "MERGE INTO @.a USING @.b ON a.id = b.id WHEN MATCHED THEN DELETE
            WHEN NOT MATCHED THEN INSERT VALUES (b.id, b.n)",
        &[(Merge, "a")],
        &["a", "b"],
    ),
    writes(
        "INSERT INTO @.part VALUES ($1, 1)",
        &[(Insert, "part")],
        &[],
    ),
    writes(
        "UPDATE @.part SET n = 1",
        &[(Update, "part"), (Update, "part_1"), (Update, "part_2")],
        &["part_1", "part_2"],
    ),
    writes(
        "DELETE FROM @.parent",
        &[(Delete, "child"), (Delete, "parent")],
        &["child", "parent"],
    ),
    // It returns rows, and writes in a part of the plan that is not its root.
    writes(
        "WITH w AS (INSERT INTO @.a VALUES (0, 0) RETURNING id) SELECT * FROM w JOIN @.b USING (id)",
        &[(Insert, "a")],
        &["b"],
    ),
    writes(
        "WITH w AS (DELETE FROM @.b RETURNING *), x AS (INSERT INTO @.log SELECT n FROM w)
            SELECT count(*) FROM w",
        &[(Delete, "b"), (Insert, "log")],
        &["b"],
    ),
    hides("CREATE TABLE @.made AS SELECT * FROM @.a", &["a"]),
    hides("SELECT * INTO @.made FROM @.a", &["a"]),
    hides(
        "CREATE MATERIALIZED VIEW @.made AS SELECT * FROM @.a",
        &["a"],
    ),
    hides("DECLARE c CURSOR FOR SELECT * FROM @.a", &["a"]),
    command("CREATE TABLE @.made (n bigint)"),
    command("DROP TABLE @.a CASCADE"),
    command("TRUNCATE @.a"),
    command("COPY @.a TO STDOUT"),
    command("SET search_path = nowhere"),
    command("LISTEN nobody"),
    command("COMMIT"),
    // It returns a row, and has no plan.
    command("SHOW search_path"),
    Shape {
        commands: &["Notify"],
        ..command("NOTIFY nobody")
    },
    // Rules make several of one, or none.
    Shape {
        sql: "INSERT INTO @.ruled VALUES ($1)",
        reads: &[],
        writes: &[(Insert, "log"), (Insert, "ruled")],
        commands: &["Notify"],
        plans: 2,
        only_reads: false,
    },
    Shape {
        sql: "INSERT INTO @.quiet VALUES (1)",
        reads: &[],
        writes: &[],
        commands: &[],
        plans: 0,
        only_reads: false,
    },
    Shape {
        sql: "",
        reads: &[],
        writes: &[],
        commands: &[],
        plans: 0,
        only_reads: false,
    },
];

fn plan(checked: &Checked) -> &QueryPlan {
    checked.plan().unwrap()
}

/// The names of the tables read; all must be in `schema`.
fn tables<'a>(plan: &'a QueryPlan, schema: &str) -> Vec<&'a str> {
    let relations = plan.reads().iter();
    let names = relations.map(|relation| {
        assert_eq!(relation.schema(), schema);
        relation.name()
    });
    names.collect()
}

/// All that a run would have changed.
async fn state(conn: &mut Conn, schema: &str) -> String {
    let mut state = String::new();
    for table in ["a", "b", "log", "part", "parent", "ruled", "quiet"] {
        let sum = format!("SELECT count(*) || ':' || coalesce(sum(n), 0) FROM {schema}.{table}");
        let sum = value(conn, &sum).await.unwrap();
        write!(state, "{table}={sum} ").unwrap();
    }
    let relations = format!(
        "SELECT string_agg(relname, ',' ORDER BY relname) FROM pg_class
            WHERE relnamespace = '{schema}'::regnamespace"
    );
    state + &value(conn, &relations).await.unwrap()
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn every_shape_of_plan_is_told_and_nothing_is_run() {
    let place = Place::new("check_shapes").await;
    let mut conn = place.open().await;
    run(&mut conn, TABLES).await;
    let before = state(&mut conn, &place.schema).await;
    let statements: Vec<_> = SHAPES
        .iter()
        .map(|shape| statement(&place.schema, shape.sql))
        .collect();
    let mut checker = Checker::open(&connector(), soon()).await.unwrap();
    // Twice: the first time leaves nothing behind for the second.
    for _ in 0..2 {
        let answers = checker.check(&statements, soon()).await.unwrap();
        for (shape, answer) in SHAPES.iter().zip(&answers) {
            let sql = shape.sql;
            let checked = answer
                .as_ref()
                .unwrap_or_else(|error| panic!("{sql}: {error}"));
            let plan = checked
                .plan()
                .unwrap_or_else(|error| panic!("{sql}: {error}"));
            assert_eq!(tables(plan, &place.schema), shape.reads, "{sql}");
            let mut writes: Vec<(Operation, &str)> = plan
                .writes()
                .iter()
                .map(|write| (write.operation(), write.relation().name()))
                .collect();
            writes.sort_by_key(|(_, name)| *name);
            assert_eq!(writes, shape.writes, "{sql}");
            let commands: Vec<&str> = plan.commands().iter().map(|command| &**command).collect();
            assert_eq!(commands, shape.commands, "{sql}");
            assert_eq!(plan.plans(), shape.plans, "{sql}");
            assert!(!plan.locks_rows(), "{sql}");
            assert_eq!(checked.only_reads(), shape.only_reads, "{sql}");
        }
    }
    checker.close().await;
    assert_eq!(state(&mut conn, &place.schema).await, before);
    place.clear().await;
}

/// It changes no data, and a transaction that may only read refuses it. Not so
/// its plan.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn locked_rows_are_told_apart() {
    let place = Place::new("check_lock").await;
    let mut conn = place.open().await;
    run(&mut conn, &TABLES[..2]).await;
    let mut checker = Checker::open(&connector(), soon()).await.unwrap();
    for strength in ["UPDATE", "NO KEY UPDATE", "SHARE", "KEY SHARE"] {
        let sql = format!("SELECT * FROM @.a JOIN @.b USING (id) FOR {strength} OF a");
        let statement = statement(&place.schema, &sql);
        let answers = checker.check(&[statement], soon()).await.unwrap();
        let checked = answers[0].as_ref().unwrap();
        assert!(
            plan(checked).locks_rows() && checked.only_reads(),
            "{strength}"
        );
        assert_eq!(tables(plan(checked), &place.schema), ["a", "b"]);
    }
    place.clear().await;
}

/// What the documentation says is missing is missing. If a version of the
/// server shows more, this test says so.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn what_no_plan_shows() {
    let place = Place::new("check_gaps").await;
    let mut conn = place.open().await;
    run(&mut conn, TABLES).await;
    run(
        &mut conn,
        &[
            "CREATE FUNCTION hidden() RETURNS bigint LANGUAGE plpgsql VOLATILE
                AS $$ BEGIN INSERT INTO log VALUES (1); RETURN 1; END $$",
            "CREATE FUNCTION inlined() RETURNS SETOF b LANGUAGE sql STABLE
                AS $$ SELECT * FROM b $$",
            "CREATE FUNCTION logs() RETURNS trigger LANGUAGE plpgsql
                AS $$ BEGIN INSERT INTO log VALUES (1); RETURN new; END $$",
            "CREATE TRIGGER t AFTER DELETE ON b FOR EACH ROW EXECUTE FUNCTION logs()",
            "ALTER TABLE a ADD FOREIGN KEY (n) REFERENCES b ON DELETE CASCADE",
        ],
    )
    .await;
    run(
        &mut conn,
        &[&format!(
            "ALTER FUNCTION inlined() SET search_path = {}",
            place.schema
        )],
    )
    .await;
    let cases: [(&str, &[&str], bool); 6] = [
        // A write that nobody sees.
        ("SELECT @.hidden()", &[], true),
        // The setting of the function is what keeps it from being replaced by
        // its body.
        ("SELECT * FROM @.inlined()", &[], true),
        // The trigger's table, and the one that the cascade empties.
        ("DELETE FROM @.b WHERE id = $1", &["b"], false),
        (
            "SELECT a.id FROM @.a LEFT JOIN @.b ON b.id = a.n",
            &["a"],
            true,
        ),
        ("SELECT * FROM @.a WHERE false", &[], true),
        (
            "SELECT * FROM @.a WHERE EXISTS (SELECT FROM @.b WHERE false)",
            &["a"],
            true,
        ),
    ];
    let statements = cases.map(|(sql, ..)| statement(&place.schema, sql));
    let mut checker = Checker::open(&connector(), soon()).await.unwrap();
    let answers = checker.check(&statements, soon()).await.unwrap();
    for ((sql, reads, only_reads), answer) in cases.iter().zip(&answers) {
        let checked = answer.as_ref().unwrap();
        assert_eq!(tables(plan(checked), &place.schema), *reads, "{sql}");
        assert_eq!(checked.only_reads(), *only_reads, "{sql}");
        assert!(
            plan(checked).writes().len() == usize::from(!only_reads),
            "{sql}"
        );
    }
    assert_eq!(
        value(&mut conn, "SELECT count(*) FROM log").await.unwrap(),
        "0"
    );
    // A function that can be replaced by its body is.
    run(&mut conn, &["ALTER FUNCTION inlined() RESET search_path"]).await;
    run(
        &mut conn,
        &[&format!(
            "CREATE OR REPLACE FUNCTION inlined() RETURNS SETOF b LANGUAGE sql STABLE
                AS $$ SELECT * FROM {}.b $$",
            place.schema
        )],
    )
    .await;
    let again = statement(&place.schema, cases[1].0);
    let answers = checker.check(&[again], soon()).await.unwrap();
    assert_eq!(
        tables(plan(answers[0].as_ref().unwrap()), &place.schema),
        ["b"]
    );
    place.clear().await;
}

/// The planner calls a function that is declared `IMMUTABLE`, falsely or not.
/// One that writes fails, in the function itself or in another that it calls;
/// one that only sends or sets does not, and leaves nothing.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn a_function_that_the_planner_calls_leaves_nothing() {
    let place = Place::new("check_immutable").await;
    let mut conn = place.open().await;
    let schema = &place.schema;
    let function = |name: &str, volatility: &str, body: &str| {
        format!(
            "CREATE FUNCTION {name}() RETURNS bigint LANGUAGE plpgsql {volatility}
                SET search_path = {schema} AS $$ BEGIN {body}; RETURN 1; END $$"
        )
    };
    run(&mut conn, &["CREATE TABLE log (n bigint)"]).await;
    for sql in [
        function("raises", "IMMUTABLE", "RAISE 'called'"),
        function("inserts", "IMMUTABLE", "INSERT INTO log VALUES (1)"),
        function("behind", "VOLATILE", "INSERT INTO log VALUES (1)"),
        function("calls", "IMMUTABLE", "PERFORM behind()"),
        function(
            "sends",
            "IMMUTABLE",
            &format!("PERFORM pg_notify('{schema}', 'sent')"),
        ),
        function(
            "sets",
            "IMMUTABLE",
            "PERFORM set_config('ryo.mark', 'set', false)",
        ),
        function(
            "looks",
            "IMMUTABLE",
            "IF current_setting('ryo.mark', true) = 'set' THEN RAISE 'it is set'; END IF",
        ),
    ] {
        run(&mut conn, &[&sql]).await;
    }

    // Another session listens meanwhile.
    let (listener, work) = Listener::new(connector(), Options::default());
    let test = async {
        let mut heard = listener.subscribe(schema).unwrap();
        assert_eq!(heard.next().await, Some(Event::Listening));

        let mut checker = Checker::open(&connector(), soon()).await.unwrap();
        // In this order: the last one looks for what the one before it set.
        let cases = [
            // It is called at all.
            ("raises", Some("P0001")),
            ("inserts", Some("0A000")),
            ("calls", Some("25006")),
            ("sends", None),
            ("sets", None),
            ("looks", None),
        ];
        let statements =
            cases.map(|(name, _)| statement(schema, &format!("SELECT @.{name}() AS n")));
        let answers = checker.check(&statements, soon()).await.unwrap();
        for ((name, refused), answer) in cases.iter().zip(&answers) {
            let checked = answer.as_ref().unwrap();
            // The description stands in any case.
            assert_eq!(checked.description().columns().unwrap()[0].name(), "n");
            let found = match checked.plan() {
                Ok(plan) => {
                    assert_eq!(plan.plans(), 1);
                    None
                }
                Err(PlanError::Refused(error)) => error.code().map(|code| code.as_str().to_owned()),
                Err(error) => panic!("{name}: {error}"),
            };
            assert_eq!(found.as_deref(), *refused, "{name}");
            assert_eq!(checked.only_reads(), refused.is_none(), "{name}");
        }
        assert_eq!(
            value(&mut conn, "SELECT count(*) FROM log").await.unwrap(),
            "0"
        );
        // The first that comes is the one sent now.
        let mut sent = Flight::new();
        sent.notify(schema, "the first").unwrap();
        assert!(conn.run(&sent).await.is_ok());
        let Some(Event::Notification { payload, .. }) = heard.next().await else {
            panic!("a notification");
        };
        assert_eq!(&*payload, "the first");
    };
    tokio::select! {
        () = test => {}
        () = work => panic!("the listener ended"),
    }
    place.clear().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn a_statement_can_be_described_and_have_no_plan() {
    let place = Place::new("check_none").await;
    let mut conn = place.open().await;
    run(
        &mut conn,
        &[
            "CREATE DOMAIN present AS bigint NOT NULL",
            "CREATE TABLE t (n present)",
        ],
    )
    .await;
    let mut checker = Checker::open(&connector(), soon()).await.unwrap();
    let deep = (0..100).fold("SELECT 1 AS n".to_owned(), |inner, _| {
        format!("SELECT * FROM ({inner} OFFSET 1) AS q")
    });
    let statements = [
        "INSERT INTO @.t VALUES ($1)",
        "SELECT * FROM @.nowhere",
        "SELECT * FROM @.t WHERE n = $1",
        &deep,
        "SELECT 1",
    ]
    .map(|sql| statement(&place.schema, sql));
    let answers = checker.check(&statements, soon()).await.unwrap();
    let [Ok(null), Err(nowhere), Ok(compared), Ok(deep), Ok(last)] = &answers[..] else {
        panic!("{answers:?}");
    };
    let Err(PlanError::Refused(error)) = null.plan() else {
        panic!("{null:?}");
    };
    assert_eq!(error.code().unwrap().as_str(), "23502");
    // What the parameter is, is known all the same.
    let types = checker
        .type_names(null.description().params(), soon())
        .await
        .unwrap();
    let present = types[0].as_ref().unwrap();
    assert!(present.name().ends_with(".present") && present.domain_base().is_some());
    assert_eq!(code(nowhere), "42P01");
    assert_eq!(tables(plan(compared), &place.schema), ["t"]);
    let Err(PlanError::Unreadable(_)) = deep.plan() else {
        panic!("{deep:?}");
    };
    assert!(!deep.only_reads() && last.only_reads());
    place.clear().await;
}

/// The time is reported and not judged: it depends on the machine.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn five_hundred_statements() {
    let place = Place::new("check_many").await;
    let mut conn = place.open().await;
    let mut create = Vec::new();
    for table in 0..20 {
        create.push(format!(
            "CREATE TABLE t{table} (id bigint PRIMARY KEY, owner bigint, name text,
                at timestamptz DEFAULT now(), price numeric(12, 2))"
        ));
        create.push(format!("CREATE INDEX ON t{table} (owner, at)"));
    }
    let create: Vec<&str> = create.iter().map(String::as_str).collect();
    run(&mut conn, &create).await;
    let statements: Vec<_> = (0..500)
        .map(|index| {
            let (one, other) = (index % 20, (index + 7) % 20);
            let sql = match index % 5 {
                0 => format!("SELECT id, name, price FROM @.t{one} WHERE id = $1 AND {index} >= 0"),
                1 => format!(
                    "SELECT a.id, b.name, sum(b.price) AS total FROM @.t{one} a
                        JOIN @.t{other} b ON b.owner = a.id
                        WHERE a.at > $1 AND b.name LIKE $2 GROUP BY a.id, b.name
                        ORDER BY total DESC LIMIT {index}"
                ),
                2 => format!("INSERT INTO @.t{one} (id, owner, name) VALUES ($1, $2, $3) RETURNING id, {index} AS n"),
                3 => format!("UPDATE @.t{one} SET name = $1, price = price + {index} WHERE id = $2"),
                _ => format!(
                    "SELECT * FROM @.t{one} WHERE owner = $1
                        AND EXISTS (SELECT FROM @.t{other} WHERE owner = {index}) ORDER BY at LIMIT 20"
                ),
            };
            statement(&place.schema, &sql)
        })
        .collect();
    let begun = Instant::now();
    let mut checker = Checker::open(&connector(), soon()).await.unwrap();
    let opened = begun.elapsed();
    let answers = checker.check(&statements, soon()).await.unwrap();
    let took = begun.elapsed();
    let version = version(&mut conn).await;
    println!("500 statements, PostgreSQL {version}: {took:?} with the connection ({opened:?})");
    for (index, answer) in answers.iter().enumerate() {
        let checked = answer.as_ref().unwrap();
        let expected = [1, 2, 0, 1, 2][index % 5];
        assert_eq!(plan(checked).reads().len(), expected, "{index}");
        assert_eq!(checked.only_reads(), !matches!(index % 5, 2 | 3));
    }
    place.clear().await;
}

/// The names are gone after each batch, and the settings are those of the
/// checker's own session.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn the_statements_of_a_batch_are_dropped_again() {
    let mut checker = Checker::open(&connector(), soon()).await.unwrap();
    // The view is read by the planner: a function that is declared immutable
    // looks at it and raises what it finds.
    let mut conn = crate::support::open().await;
    let place = Place::new("check_names").await;
    let create = format!(
        "CREATE FUNCTION {}.names() RETURNS bigint LANGUAGE plpgsql IMMUTABLE AS $$ BEGIN
            RAISE '% % %', (SELECT count(*) FROM pg_prepared_statements),
                current_setting('plan_cache_mode'), current_setting('enable_partition_pruning');
            END $$",
        place.schema
    );
    run(&mut conn, &[&create]).await;
    let many = vec![statement("", "SELECT 1"); 50];
    checker.check(&many, soon()).await.unwrap();
    let names = statement(&place.schema, "SELECT @.names()");
    let answers = checker.check(&[names], soon()).await.unwrap();
    let Err(PlanError::Refused(error)) = answers[0].as_ref().unwrap().plan() else {
        panic!("{answers:?}");
    };
    // One, which is the statement itself.
    assert_eq!(error.message(), "1 force_generic_plan off");
    let mode = "current_setting('plan_cache_mode')";
    assert_eq!(value(&mut conn, mode).await.unwrap(), "auto");
    place.clear().await;
}
