//! Every type of the storage table (§17.8(2)), at its limits, through a
//! table of the column types the rule names, and its arrays.

use ryo_pg::api::{Params, Rows, TypeOid};
use ryo_pg::conn::Conn;
use ryo_pg::types::{
    Bool, Bytea, Codec, Date, DecodeError, Float8, Int8, Jsonb, Numeric, Text, Timestamptz, Uuid,
    push, push_array, read, read_array,
};

use crate::{open, query, unique};

const ONE: i128 = 1_000_000_000_000_000_000;

/// One value of each type, or a null.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Row<'a> {
    flag: Option<bool>,
    count: Option<i64>,
    price: Option<i128>,
    cents: Option<i128>,
    ratio: Option<f64>,
    name: Option<&'a str>,
    digest: Option<&'a [u8]>,
    at: Option<i64>,
    day: Option<i32>,
    id: Option<[u8; 16]>,
    data: Option<&'a str>,
}

const COLUMNS: &str = "flag boolean, count bigint, price numeric(39, 18), cents numeric(23, 2), \
     ratio double precision, name text COLLATE \"C\", digest bytea, at timestamptz, day date, \
     id uuid, data jsonb";

impl Row<'_> {
    fn push(&self, params: &mut Params) {
        push::<Bool>(params, self.flag).unwrap();
        push::<Int8>(params, self.count).unwrap();
        push::<Numeric>(params, self.price).unwrap();
        push::<Numeric>(params, self.cents).unwrap();
        push::<Float8>(params, self.ratio).unwrap();
        push::<Text>(params, self.name).unwrap();
        push::<Bytea>(params, self.digest).unwrap();
        push::<Timestamptz>(params, self.at).unwrap();
        push::<Date>(params, self.day).unwrap();
        push::<Uuid>(params, self.id).unwrap();
        push::<Jsonb>(params, self.data).unwrap();
    }
}

fn read_row(rows: &Rows, index: usize) -> Row<'_> {
    let row = rows.row(index).unwrap();
    Row {
        flag: read::<Bool>(&row, 0).unwrap(),
        count: read::<Int8>(&row, 1).unwrap(),
        price: read::<Numeric>(&row, 2).unwrap(),
        cents: read::<Numeric>(&row, 3).unwrap(),
        ratio: read::<Float8>(&row, 4).unwrap(),
        name: read::<Text>(&row, 5).unwrap(),
        digest: read::<Bytea>(&row, 6).unwrap(),
        at: read::<Timestamptz>(&row, 7).unwrap(),
        day: read::<Date>(&row, 8).unwrap(),
        id: read::<Uuid>(&row, 9).unwrap(),
        data: read::<Jsonb>(&row, 10).unwrap(),
    }
}

/// The largest whole cents: the range of a decimal cut to two places.
const MAX_CENTS: i128 = i128::MAX / (ONE / 100) * (ONE / 100);

fn rows(large: &str) -> Vec<Row<'_>> {
    let first = Row {
        flag: Some(true),
        count: Some(i64::MAX),
        price: Some(i128::MAX),
        cents: Some(MAX_CENTS),
        ratio: Some(f64::MAX),
        name: Some(large),
        digest: Some(large.as_bytes()),
        at: Some(Timestamptz::MAX),
        day: Some(Date::MAX),
        id: Some([0xFF; 16]),
        data: Some(r#"{"a": [1, 2.5, null, "\\u0000 \u0001 ü"]}"#),
    };
    let last = Row {
        flag: Some(false),
        count: Some(i64::MIN),
        price: Some(i128::MIN),
        cents: Some(-MAX_CENTS),
        ratio: Some(f64::MIN),
        name: Some(""),
        digest: Some(&[]),
        at: Some(Timestamptz::MIN),
        day: Some(Date::MIN),
        id: Some([0; 16]),
        data: Some("null"),
    };
    let small = Row {
        flag: Some(false),
        count: Some(0),
        price: Some(1),
        cents: Some(ONE / 100),
        ratio: Some(5e-324),
        name: Some("\u{1}\u{7f}\u{10ffff}"),
        digest: Some(&[0, 0xFF]),
        at: Some(-1),
        day: Some(0),
        id: Some([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]),
        data: Some("{}"),
    };
    let zero = Row {
        price: Some(0),
        cents: Some(0),
        ratio: Some(-0.0),
        at: Some(0),
        ..small
    };
    let infinite = Row {
        price: Some(-1),
        ratio: Some(f64::INFINITY),
        at: Some(946_684_800_000_000),
        ..small
    };
    let none = Row {
        flag: None,
        count: None,
        price: None,
        cents: None,
        ratio: None,
        name: None,
        digest: None,
        at: None,
        day: None,
        id: None,
        data: None,
    };
    let mut all = vec![first, last, small, zero, infinite, none];
    // A null in every position, the others at their limits.
    all.extend([
        Row {
            flag: None,
            ..first
        },
        Row {
            count: None,
            ..last
        },
        Row {
            price: None,
            ..first
        },
        Row {
            cents: None,
            ..last
        },
        Row {
            ratio: None,
            ..first
        },
        Row { name: None, ..last },
        Row {
            digest: None,
            ..first
        },
        Row { at: None, ..last },
        Row { day: None, ..first },
        Row { id: None, ..last },
        Row {
            data: None,
            ..first
        },
    ]);
    all
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn every_type_comes_back_at_its_limits_and_as_null() {
    let mut conn = open().await;
    let table = unique("types_storage");
    let none = Params::new();
    query(
        &mut conn,
        &format!("CREATE TABLE {table} (n bigint, {COLUMNS})"),
        &none,
    )
    .await;
    // Past what the server keeps in the row itself.
    let large = "Zoë🦀".repeat(100_000);
    let expected = rows(&large);
    let insert =
        format!("INSERT INTO {table} VALUES ($12, $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)");
    let select = format!(
        "SELECT flag, count, price, cents, ratio, name, digest, at, day, id, data FROM {table} ORDER BY n"
    );
    for (n, row) in (0..).zip(&expected) {
        let mut params = Params::new();
        row.push(&mut params);
        push::<Int8>(&mut params, Some(n)).unwrap();
        query(&mut conn, &insert, &params).await;
    }
    let rows = query(&mut conn, &select, &none).await;
    assert_eq!(rows.len(), expected.len());
    for (n, row) in expected.iter().enumerate() {
        let found = read_row(&rows, n);
        assert!(found == *row, "row {n}");
        let sign = |row: &Row<'_>| row.ratio.map(f64::is_sign_negative);
        assert_eq!(sign(&found), sign(row));
    }

    // What the server says these values are, in its own words.
    let words = format!(
        "SELECT flag::text, count::text, price::text, cents::text, ratio::text, left(name, 5), \
         encode(left_bytes, 'hex'), to_char(at, 'YYYY-MM-DD HH24:MI:SS.US'), \
         day::text, id::text, data ->> 'a' \
         FROM (SELECT *, substring(digest for 3) AS left_bytes FROM {table}) AS t WHERE n < 3 ORDER BY n"
    );
    let rows = query(&mut conn, &words, &none).await;
    let said = |n: usize| -> Vec<Option<String>> {
        let row = rows.row(n).unwrap();
        (0..row.len())
            .map(|i| read::<Text>(&row, i).unwrap().map(str::to_owned))
            .collect()
    };
    let some = |words: [&str; 11]| {
        words
            .map(|word| (word != "-").then(|| word.to_owned()))
            .to_vec()
    };
    assert_eq!(
        said(0),
        some([
            "true",
            "9223372036854775807",
            "170141183460469231731.687303715884105727",
            "170141183460469231731.68",
            "1.7976931348623157e+308",
            "Zoë🦀Z",
            "5a6fc3",
            "9999-12-31 23:59:59.999999",
            "9999-12-31",
            "ffffffff-ffff-ffff-ffff-ffffffffffff",
            r#"[1, 2.5, null, "\\u0000 \u0001 ü"]"#,
        ])
    );
    assert_eq!(
        said(1),
        some([
            "false",
            "-9223372036854775808",
            "-170141183460469231731.687303715884105728",
            "-170141183460469231731.68",
            "-1.7976931348623157e+308",
            "",
            "",
            "0001-01-01 00:00:00.000000",
            "0001-01-01",
            "00000000-0000-0000-0000-000000000000",
            "-",
        ])
    );
    assert_eq!(
        said(2),
        some([
            "false",
            "0",
            "0.000000000000000001",
            "0.01",
            "5e-324",
            "\u{1}\u{7f}\u{10ffff}",
            "00ff",
            "1969-12-31 23:59:59.999999",
            "1970-01-01",
            "01020304-0506-0708-090a-0b0c0d0e0f10",
            "-",
        ])
    );
    query(&mut conn, &format!("DROP TABLE {table}"), &none).await;
}

/// Sends an array through the server, as a value and element by element.
async fn round_trip<'v, C: Codec>(conn: &mut Conn, name: &str, values: &[Option<C::Value<'v>>])
where
    for<'a> C::Value<'a>: PartialEq<C::Value<'v>> + std::fmt::Debug,
{
    let mut params = Params::new();
    push_array::<C>(&mut params, values.iter().copied()).unwrap();
    let sql = format!(
        "SELECT $1, array_length($1, 1)::bigint, array(SELECT x FROM unnest($1) WITH ORDINALITY AS t(x, n) ORDER BY n)::{name}[]"
    );
    let rows = query(conn, &sql, &params).await;
    let row = rows.row(0).unwrap();
    for column in [0, 2] {
        let array = read_array::<C>(&row, column).unwrap().unwrap();
        assert_eq!(array.len(), values.len(), "{name}");
        for (found, expected) in array.iter().zip(values) {
            match (found.unwrap(), *expected) {
                (Some(found), Some(expected)) => assert_eq!(found, expected, "{name}"),
                (found, expected) => assert_eq!(found.is_none(), expected.is_none(), "{name}"),
            }
        }
        // The server's bytes for the array are the codec's own.
        assert_eq!(row.get(column), params.get(0).unwrap().value, "{name}");
    }
    let len = (!values.is_empty()).then_some(values.len() as i64);
    assert_eq!(read::<Int8>(&row, 1), Ok(len));

    // A null array is not an empty one.
    let mut null = Params::new();
    null.push_null(C::ARRAY_OID);
    let rows = query(conn, "SELECT $1", &null).await;
    assert!(read_array::<C>(&rows.row(0).unwrap(), 0).unwrap().is_none());
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn arrays_of_every_type_come_back() {
    let mut conn = open().await;
    let conn = &mut conn;
    // Nothing, then a null in every position beside the limits, and alone.
    macro_rules! all {
        ($codec:ident, $name:literal, $low:expr, $high:expr) => {{
            type Value = <$codec as Codec>::Value<'static>;
            let (low, high): (Option<Value>, Option<Value>) = (Some($low), Some($high));
            let cases: [&[Option<Value>]; 7] = [
                &[],
                &[None],
                &[low],
                &[low, high],
                &[None, low, high],
                &[low, None, high],
                &[low, high, None],
            ];
            for case in cases {
                round_trip::<$codec>(conn, $name, case).await;
            }
        }};
    }
    all!(Bool, "boolean", false, true);
    all!(Int8, "bigint", i64::MIN, i64::MAX);
    all!(Numeric, "numeric", i128::MIN, i128::MAX);
    all!(Float8, "double precision", f64::MIN, f64::INFINITY);
    all!(Text, "text", "", "{\"quoted\", NULL}");
    all!(Bytea, "bytea", &[], &[0, 0xFF]);
    all!(
        Timestamptz,
        "timestamptz",
        Timestamptz::MIN,
        Timestamptz::MAX
    );
    all!(Date, "date", Date::MIN, Date::MAX);
    all!(Uuid, "uuid", [0; 16], [0xFF; 16]);
    all!(Jsonb, "jsonb", "null", "{\"a\": [1, 2]}");

    // Two dimensions are refused, and a lower bound of its own is not.
    let rows = query(
        conn,
        "SELECT ARRAY[[1, 2], [3, 4]]::bigint[], '[5:6]={7,8}'::bigint[]",
        &Params::new(),
    )
    .await;
    let row = rows.row(0).unwrap();
    assert_eq!(
        read_array::<Int8>(&row, 0).unwrap_err(),
        DecodeError::Dimensions { found: 2 }
    );
    let array = read_array::<Int8>(&row, 1).unwrap().unwrap();
    assert!(array.iter().eq([Ok(Some(7)), Ok(Some(8))]));
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn the_constants_are_the_servers() {
    let mut conn = open().await;
    let types = [
        ("bool", Bool::OID, Bool::ARRAY_OID),
        ("int8", Int8::OID, Int8::ARRAY_OID),
        ("numeric", Numeric::OID, Numeric::ARRAY_OID),
        ("float8", Float8::OID, Float8::ARRAY_OID),
        ("text", Text::OID, Text::ARRAY_OID),
        ("bytea", Bytea::OID, Bytea::ARRAY_OID),
        ("timestamptz", Timestamptz::OID, Timestamptz::ARRAY_OID),
        ("date", Date::OID, Date::ARRAY_OID),
        ("uuid", Uuid::OID, Uuid::ARRAY_OID),
        ("jsonb", Jsonb::OID, Jsonb::ARRAY_OID),
    ];
    for (name, oid, array) in types {
        let sql = format!(
            "SELECT oid::bigint, typarray::bigint FROM pg_type WHERE oid = 'pg_catalog.{name}'::regtype"
        );
        let rows = query(&mut conn, &sql, &Params::new()).await;
        let row = rows.row(0).unwrap();
        assert_eq!(read::<Int8>(&row, 0), Ok(Some(i64::from(oid.0))), "{name}");
        assert_eq!(
            read::<Int8>(&row, 1),
            Ok(Some(i64::from(array.0))),
            "{name}"
        );
    }
}

/// The server's own bytes for a decimal are the codec's, digit for digit.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn a_decimal_is_written_as_the_server_writes_it() {
    let mut conn = open().await;
    let mut values = vec![0, 1, -1, 99, -100, i128::MAX, i128::MIN];
    for zeros in 0..=38 {
        for lead in [1, 7, 12, 9_999, 10_001] {
            let value = 10_i128
                .checked_pow(zeros)
                .and_then(|unit| unit.checked_mul(lead));
            values.extend(
                value
                    .into_iter()
                    .flat_map(|value| [value, -value, value - 1]),
            );
        }
    }
    let sql = "SELECT numeric_send($1::text::numeric(39, 18)), numeric_send($2)";
    for value in values {
        let mut params = Params::new();
        push::<Text>(&mut params, Some(&super::decimals::text_of(value))).unwrap();
        push::<Numeric>(&mut params, Some(value)).unwrap();
        let rows = query(&mut conn, sql, &params).await;
        let row = rows.row(0).unwrap();
        let ours = params.get(1).unwrap().value;
        assert_eq!(read::<Bytea>(&row, 0).unwrap(), ours, "{value}");
        assert_eq!(read::<Bytea>(&row, 1).unwrap(), ours, "{value}");
    }
}

/// Values that PostgreSQL has and the language does not (§6.5, §6.8), and
/// the numbers a hand-written statement can compute.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn what_the_language_does_not_have_is_told_apart() {
    let mut conn = open().await;
    let conn = &mut conn;
    let rounded = |rounded| Err(DecodeError::MorePlaces { rounded });
    for (sql, expected) in [
        ("'NaN'", Err(DecodeError::NotFinite)),
        ("'Infinity'", Err(DecodeError::NotFinite)),
        ("'-Infinity'", Err(DecodeError::NotFinite)),
        ("1e40", Err(DecodeError::OutOfRange)),
        ("-1e1000", Err(DecodeError::OutOfRange)),
        ("170141183460469231731.687303715884105727", Ok(i128::MAX)),
        (
            "170141183460469231731.687303715884105728",
            Err(DecodeError::OutOfRange),
        ),
        ("-170141183460469231731.687303715884105728", Ok(i128::MIN)),
        (
            "-170141183460469231731.687303715884105729",
            Err(DecodeError::OutOfRange),
        ),
        ("1::numeric / 3", rounded(333_333_333_333_333_333)),
        ("0.0000000000000000005", rounded(0)),
        ("0.0000000000000000015", rounded(2)),
        ("-0.0000000000000000025", rounded(-2)),
        ("0.00000000000000000250000000000000000001", rounded(3)),
        ("1.50000000000000000000000000", Ok(ONE + ONE / 2)),
        ("0.00", Ok(0)),
        (
            "sum(x) FROM (VALUES (0.1), (0.2)) AS t(x)",
            Ok(ONE / 10 * 3),
        ),
    ] {
        let sql = match sql.contains("FROM") {
            true => format!("SELECT {sql}"),
            false => format!("SELECT ({sql})::numeric"),
        };
        let rows = query(conn, &sql, &Params::new()).await;
        assert_eq!(
            read::<Numeric>(&rows.row(0).unwrap(), 0),
            expected.map(Some),
            "{sql}"
        );
    }
    for (sql, expected) in [
        ("'infinity'", Err(DecodeError::NotFinite)),
        ("'-infinity'", Err(DecodeError::NotFinite)),
        ("'10000-01-01 00:00:00Z'", Err(DecodeError::OutOfRange)),
        (
            "'0001-12-31 23:59:59.999999Z BC'",
            Err(DecodeError::OutOfRange),
        ),
        (
            "'294276-12-31 23:59:59.999999Z'",
            Err(DecodeError::OutOfRange),
        ),
        ("'1970-01-01 01:00:00+01'", Ok(0)),
        ("to_timestamp(1.5)", Ok(1_500_000)),
    ] {
        let rows = query(conn, &format!("SELECT {sql}::timestamptz"), &Params::new()).await;
        assert_eq!(
            read::<Timestamptz>(&rows.row(0).unwrap(), 0),
            expected.map(Some),
            "{sql}"
        );
    }
    for (sql, expected) in [
        ("infinity", Err(DecodeError::NotFinite)),
        ("-infinity", Err(DecodeError::NotFinite)),
        ("10000-01-01", Err(DecodeError::OutOfRange)),
        ("0001-12-31 BC", Err(DecodeError::OutOfRange)),
        ("4713-01-01 BC", Err(DecodeError::OutOfRange)),
        ("2000-02-29", Ok(11_016)),
    ] {
        let rows = query(conn, &format!("SELECT '{sql}'::date"), &Params::new()).await;
        assert_eq!(
            read::<Date>(&rows.row(0).unwrap(), 0),
            expected.map(Some),
            "{sql}"
        );
    }
    let sql = "SELECT 'NaN'::float8, 'NaN'::float8 = $1, 1::integer, 'x'::varchar";
    let mut params = Params::new();
    push::<Float8>(&mut params, Some(-f64::NAN)).unwrap();
    let rows = query(conn, sql, &params).await;
    let row = rows.row(0).unwrap();
    let nan = read::<Float8>(&row, 0).unwrap().unwrap();
    assert_eq!(nan.to_bits(), f64::NAN.to_bits());
    assert_eq!(read::<Bool>(&row, 1), Ok(Some(true)));
    let integer = DecodeError::WrongType {
        expected: TypeOid::INT8,
        found: TypeOid::INT4,
    };
    assert_eq!(read::<Int8>(&row, 2), Err(integer));
    assert!(matches!(
        read::<Text>(&row, 3),
        Err(DecodeError::WrongType { .. })
    ));
}

/// The smaller scales of §17.8(2): a value that has no more places comes
/// back as it was, at the ends of the range for each scale.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn every_scale_holds_its_part_of_the_range() {
    let mut conn = open().await;
    for scale in 0..=18_u32 {
        let unit = 10_i128.pow(18 - scale);
        let (max, min) = (i128::MAX / unit * unit, i128::MIN / unit * unit);
        let values = [max, min, unit, -unit, 0].map(Some);
        let mut params = Params::new();
        push_array::<Numeric>(&mut params, values).unwrap();
        let sql = format!(
            "SELECT array(SELECT x::numeric({}, {scale}) FROM unnest($1) WITH ORDINALITY AS t(x, n) ORDER BY n)",
            21 + scale
        );
        let rows = query(&mut conn, &sql, &params).await;
        let array = read_array::<Numeric>(&rows.row(0).unwrap(), 0)
            .unwrap()
            .unwrap();
        assert!(array.iter().eq(values.map(Ok)), "scale {scale}");
    }
}
