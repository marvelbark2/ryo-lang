//! Parameters, columns, refusals and the names of types.

use ryo_pg::api::{Statement, TxStatus, TypeOid};
use ryo_pg::conn::Conn;
use ryo_pg::describe::{BATCH_STATEMENTS, describe, type_names};

use crate::support::{Place, open, run, soon, value};
use crate::{code, column_types, names, statement};

/// The number of a type or a table, by a cast that finds it.
async fn oid(conn: &mut Conn, sql: &str) -> u32 {
    value(conn, &format!("({sql})::oid"))
        .await
        .unwrap()
        .parse()
        .unwrap()
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn columns_have_a_type_a_modifier_and_an_origin() {
    let place = Place::new("desc_cols").await;
    let mut conn = place.open().await;
    run(
        &mut conn,
        &[
            "CREATE TABLE t (id bigint NOT NULL, gone int, name varchar(10), price numeric(8, 2))",
            "ALTER TABLE t DROP COLUMN gone",
            "CREATE VIEW v AS SELECT name AS label, id FROM t",
        ],
    )
    .await;
    let table = oid(&mut conn, "'t'::regclass").await;
    let view = oid(&mut conn, "'v'::regclass").await;
    let statements = [
        "SELECT id, name, price, id + 1 AS next FROM t WHERE id = $1 AND name = $2",
        "SELECT * FROM v",
        "SELECT FROM t",
        "INSERT INTO t VALUES ($1, $2, $3)",
        "INSERT INTO t VALUES ($1) RETURNING id",
    ]
    .map(|sql| statement(&place.schema, sql));
    let answers = describe(&mut conn, &statements, soon()).await.unwrap();
    let answers: Vec<_> = answers.into_iter().map(Result::unwrap).collect();

    let of = |index: usize| -> Vec<_> {
        let columns = answers[index].columns().unwrap();
        let shown = columns.iter().map(|column| {
            let origin = column.table_oid().zip(column.column_number());
            (column.name(), column.ty().0, column.type_modifier(), origin)
        });
        shown.collect()
    };
    // The numbers of the columns are those of the table, with the one that was
    // dropped. An expression comes from nowhere.
    let expected = [
        ("id", 20, -1, Some((table, 1))),
        ("name", 1_043, 14, Some((table, 3))),
        ("price", 1_700, (8 << 16 | 2) + 4, Some((table, 4))),
        ("next", 20, -1, None),
    ];
    assert_eq!(of(0), expected);
    // A view's columns are its own.
    let expected = [
        ("label", 1_043, 14, Some((view, 1))),
        ("id", 20, -1, Some((view, 2))),
    ];
    assert_eq!(of(1), expected);
    // Rows without columns are not the same as no rows.
    assert_eq!(answers[2].columns().map(|columns| columns.len()), Some(0));
    assert_eq!(answers[3].columns(), None);
    assert_eq!(of(4), [("id", 20, -1, Some((table, 1)))]);
    let params =
        |index: usize| -> Vec<u32> { answers[index].params().iter().map(|ty| ty.0).collect() };
    assert_eq!(
        (params(0), params(3)),
        (vec![20, 25], vec![20, 1_043, 1_700])
    );
    assert_eq!(
        value(&mut conn, "SELECT count(*) FROM t").await.unwrap(),
        "0"
    );
    place.clear().await;
}

/// A type that the caller names is kept; what nobody names is found.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn declared_types_are_kept() {
    let mut conn = open().await;
    let (int4, int8, unspecified) = (TypeOid(23), TypeOid::INT8, TypeOid::UNSPECIFIED);
    let statements = [
        Statement::new("SELECT $1", [int8]).unwrap(),
        Statement::new("SELECT 1::bigint + $1", [int4]).unwrap(),
        Statement::new("SELECT $1 + $2", [int4, unspecified]).unwrap(),
        // Alone it is text to the server.
        Statement::new("SELECT $1 AS it", []).unwrap(),
    ];
    let answers = describe(&mut conn, &statements, soon()).await.unwrap();
    let params: Vec<&[TypeOid]> = answers
        .iter()
        .map(|answer| answer.as_ref().unwrap().params())
        .collect();
    let expected: [&[TypeOid]; 4] = [&[int8], &[int4], &[int4, int4], &[TypeOid(25)]];
    assert_eq!(params, expected);
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn a_domain_is_seen_where_a_parameter_is_written_and_nowhere_else() {
    let place = Place::new("desc_dom").await;
    let mut conn = place.open().await;
    run(
        &mut conn,
        &[
            "CREATE DOMAIN small AS bigint CHECK (VALUE < 10)",
            "CREATE DOMAIN tiny AS small CHECK (VALUE < 5)",
            "CREATE TABLE t (n small, m tiny)",
        ],
    )
    .await;
    let statements = [
        "INSERT INTO t VALUES ($1, $2)",
        "UPDATE t SET n = $1 WHERE m = $2",
        "SELECT $1::tiny AS cast_to",
        "SELECT n, m FROM t WHERE n = $1",
    ]
    .map(|sql| statement(&place.schema, sql));
    let answers = describe(&mut conn, &statements, soon()).await.unwrap();
    let answers: Vec<_> = answers.into_iter().map(Result::unwrap).collect();
    let mut params = Vec::new();
    for answer in &answers {
        params.push(names(&mut conn, &place.schema, answer.params()).await);
    }
    let expected: [&[&str]; 4] = [
        &["small", "tiny"],
        &["small", "bigint"],
        &["tiny"],
        &["bigint"],
    ];
    assert_eq!(params, expected);
    let int8 = TypeOid::INT8;
    assert_eq!(column_types(&answers[2]), [("cast_to", int8)]);
    assert_eq!(column_types(&answers[3]), [("n", int8), ("m", int8)]);
    place.clear().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn a_refusal_has_its_place_and_leaves_the_others_alone() {
    let mut conn = open().await;
    // Placed by characters, not bytes: `é` is one of them.
    let refused = [
        ("SELEC 1", "42601", Some(1)),
        ("SELECT 'é' FRM t", "42601", Some(16)),
        ("SELECT 1; SELECT 2", "42601", None),
        ("SELECT 'é', nope", "42703", Some(13)),
        ("SELECT 1 FROM nowhere", "42P01", Some(15)),
        ("SELECT $1 IS NULL", "42P18", None),
        ("SELECT 1 +", "42601", Some(11)),
    ];
    let mut statements = Vec::new();
    for (sql, ..) in refused {
        statements.push(statement("", sql));
        statements.push(statement("", "SELECT 7 AS good"));
    }
    let answers = describe(&mut conn, &statements, soon()).await.unwrap();
    for (pair, (sql, expected, position)) in answers.chunks(2).zip(refused) {
        let refusal = pair[0].as_ref().unwrap_err();
        assert_eq!(
            (code(refusal).as_str(), refusal.position()),
            (expected, position),
            "{sql}"
        );
        assert_eq!(
            column_types(pair[1].as_ref().unwrap()),
            [("good", TypeOid(23))]
        );
    }
    assert_eq!((conn.status(), conn.replies_awaited()), (TxStatus::Idle, 0));
    assert_eq!(value(&mut conn, "7").await.unwrap(), "7");
}

/// The first refusal fails it, so the connection is to be in no transaction.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn in_a_transaction_a_refusal_takes_the_others_with_it() {
    let mut conn = open().await;
    run(&mut conn, &["BEGIN"]).await;
    let statements = ["SELECT 1", "SELECT nothing", "SELECT 2"].map(|sql| statement("", sql));
    let answers = describe(&mut conn, &statements, soon()).await.unwrap();
    assert!(answers[0].is_ok());
    let codes = [1, 2].map(|index| code(answers[index].as_ref().unwrap_err()));
    assert_eq!(codes, ["42703", "25P02"]);
    assert_eq!(conn.status(), TxStatus::Failed);
}

/// Far more than the sockets hold in either direction, in several batches.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn thousands_of_statements_do_not_hang() {
    let mut conn = open().await;
    let columns: Vec<String> = (0..60)
        .map(|index| format!("{index} AS a_column_with_a_long_name_{index}"))
        .collect();
    let columns = columns.join(", ");
    let count = 2 * BATCH_STATEMENTS + 500;
    let statements: Vec<Statement> = (0..count)
        .map(|index| statement("", &format!("SELECT {columns}, {index} AS number_{index}")))
        .collect();
    let answers = describe(&mut conn, &statements, soon()).await.unwrap();
    assert_eq!(answers.len(), count);
    for (index, answer) in answers.iter().enumerate() {
        let columns = column_types(answer.as_ref().unwrap());
        assert_eq!(
            (columns.len(), columns[60].0),
            (61, format!("number_{index}").as_str())
        );
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn types_have_names_and_domains_a_base() {
    let place = Place::new("desc_types").await;
    let mut conn = place.open().await;
    run(
        &mut conn,
        &[
            "CREATE DOMAIN small AS bigint",
            "CREATE DOMAIN tiny AS small",
            "CREATE DOMAIN list AS text[]",
            r#"CREATE TYPE "A Mood" AS ENUM ('good', 'bad')"#,
        ],
    )
    .await;
    let mut types = Vec::new();
    for name in [
        "tiny",
        "bigint",
        "small",
        "text[]",
        "tiny",
        "list",
        "small[]",
        r#""A Mood""#,
    ] {
        types.push(TypeOid(oid(&mut conn, &format!("'{name}'::regtype")).await));
    }
    // Numbers that no type has, 0 for "not known" among them.
    types.extend([TypeOid(0), TypeOid(u32::MAX), TypeOid(1_043)]);
    let answers = type_names(&mut conn, &types, soon()).await.unwrap();
    let answers: Vec<_> = answers
        .iter()
        .map(|answer| {
            answer
                .as_ref()
                .map(|name| (name.name(), name.domain_base()))
        })
        .collect();
    let int8 = Some(TypeOid::INT8);
    let expected = [
        // Through the domain between them, and once for each time it is asked.
        Some(("tiny", int8)),
        Some(("bigint", None)),
        Some(("small", int8)),
        Some(("text[]", None)),
        Some(("tiny", int8)),
        Some(("list", Some(types[3]))),
        Some(("small[]", None)),
        Some((r#""A Mood""#, None)),
        // The server's own word for number 0 is no name of a type.
        None,
        None,
        Some(("character varying", None)),
    ];
    assert_eq!(answers, expected);
    assert_eq!(type_names(&mut conn, &[], soon()).await, Ok(vec![]));
    // A session that does not look in the schema gets the whole name.
    let mut other = open().await;
    let answers = type_names(&mut other, &types[..1], soon()).await.unwrap();
    let whole = format!("{}.tiny", place.schema);
    assert_eq!(answers[0].as_ref().unwrap().name(), whole);
    place.clear().await;
}
