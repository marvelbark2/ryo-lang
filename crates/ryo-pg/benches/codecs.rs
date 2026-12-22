//! Decoding a result's rows, and `numeric` alone both ways.
//!
//! The row has one column of each type of the storage table (§17.8(2)): ten.
//! `columns_checked_once` is how a generated decoder reads it;
//! `each_value_checked` adds the check of the type for every value. The bound
//! of the plan is 150 ns for a row.
//!
//! ```text
//! cargo bench -p ryo-pg --bench codecs
//! ```

use std::hint::black_box;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use ryo_pg::api::{Column, Params, Row, Rows};
use ryo_pg::types::{
    Bool, Bytea, Codec, Date, DecodeError, Float8, Int8, Jsonb, Numeric, Text, Timestamptz, Uuid,
    check_column, push, read,
};

const ROWS: usize = 1_000;

/// One value of each type, as a program would hold them.
#[derive(Clone, Copy, Default)]
struct Record<'a> {
    id: Option<[u8; 16]>,
    active: Option<bool>,
    count: Option<i64>,
    price: Option<i128>,
    ratio: Option<f64>,
    name: Option<&'a str>,
    digest: Option<&'a [u8]>,
    created: Option<i64>,
    day: Option<i32>,
    settings: Option<&'a str>,
}

impl Record<'_> {
    fn columns() -> Arc<[Column]> {
        Arc::from([
            Column::new("id", Uuid::OID),
            Column::new("active", Bool::OID),
            Column::new("count", Int8::OID),
            Column::new("price", Numeric::OID),
            Column::new("ratio", Float8::OID),
            Column::new("name", Text::OID),
            Column::new("digest", Bytea::OID),
            Column::new("created", Timestamptz::OID),
            Column::new("day", Date::OID),
            Column::new("settings", Jsonb::OID),
        ])
    }

    fn check(columns: &[Column]) -> Result<(), DecodeError> {
        check_column::<Uuid>(columns, 0)?;
        check_column::<Bool>(columns, 1)?;
        check_column::<Int8>(columns, 2)?;
        check_column::<Numeric>(columns, 3)?;
        check_column::<Float8>(columns, 4)?;
        check_column::<Text>(columns, 5)?;
        check_column::<Bytea>(columns, 6)?;
        check_column::<Timestamptz>(columns, 7)?;
        check_column::<Date>(columns, 8)?;
        check_column::<Jsonb>(columns, 9)
    }

    fn push(&self, params: &mut Params) {
        push::<Uuid>(params, self.id).unwrap();
        push::<Bool>(params, self.active).unwrap();
        push::<Int8>(params, self.count).unwrap();
        push::<Numeric>(params, self.price).unwrap();
        push::<Float8>(params, self.ratio).unwrap();
        push::<Text>(params, self.name).unwrap();
        push::<Bytea>(params, self.digest).unwrap();
        push::<Timestamptz>(params, self.created).unwrap();
        push::<Date>(params, self.day).unwrap();
        push::<Jsonb>(params, self.settings).unwrap();
    }
}

fn known<'a>(row: &Row<'a>) -> Result<Record<'a>, DecodeError> {
    Ok(Record {
        id: row.get(0).map(Uuid::decode).transpose()?,
        active: row.get(1).map(Bool::decode).transpose()?,
        count: row.get(2).map(Int8::decode).transpose()?,
        price: row.get(3).map(Numeric::decode).transpose()?,
        ratio: row.get(4).map(Float8::decode).transpose()?,
        name: row.get(5).map(Text::decode).transpose()?,
        digest: row.get(6).map(Bytea::decode).transpose()?,
        created: row.get(7).map(Timestamptz::decode).transpose()?,
        day: row.get(8).map(Date::decode).transpose()?,
        settings: row.get(9).map(Jsonb::decode).transpose()?,
    })
}

fn checked<'a>(row: &Row<'a>) -> Result<Record<'a>, DecodeError> {
    Ok(Record {
        id: read::<Uuid>(row, 0)?,
        active: read::<Bool>(row, 1)?,
        count: read::<Int8>(row, 2)?,
        price: read::<Numeric>(row, 3)?,
        ratio: read::<Float8>(row, 4)?,
        name: read::<Text>(row, 5)?,
        digest: read::<Bytea>(row, 6)?,
        created: read::<Timestamptz>(row, 7)?,
        day: read::<Date>(row, 8)?,
        settings: read::<Jsonb>(row, 9)?,
    })
}

/// Rows that differ from one another, so that nothing is learnt by heart:
/// every eighth value is null, prices have 1 to 7 digits, and names 8 to 23
/// bytes with a letter outside ASCII in some.
fn rows() -> Rows {
    let names = [
        "Ada Lovelace",
        "Grace Brewster Hopper",
        "Zoë Quinn-Hernández",
        "Edsger W. Dijkstra",
        "K. Iverson",
    ];
    let mut rows = Rows::new(Record::columns());
    let mut params = Params::new();
    for i in 0..ROWS {
        let n = i as i64;
        let id = (n as u128).wrapping_mul(0x9E37_79B9_7F4A_7C15_F39C_C060_5CED_C835);
        let id = id.to_be_bytes();
        let digest = [id, id].concat();
        let settings = format!(r#"{{"theme":"dark","columns":{i},"pinned":[1,2,3]}}"#);
        let cents = (n * 7_919) % 10_i64.pow(1 + (i % 7) as u32);
        let mut record = Record {
            id: Some(id),
            active: Some(i % 3 == 0),
            count: Some(n * n),
            price: Some(i128::from(cents) * 10_i128.pow(16)),
            ratio: Some(n as f64 / 7.0),
            name: Some(names[i % names.len()]),
            digest: Some(&digest),
            created: Some(1_760_000_000_000_000 + n * 1_234_567),
            day: Some(20_000 + n as i32),
            settings: Some(&settings),
        };
        if i % 8 == 0 {
            match i / 8 % 5 {
                0 => record.price = None,
                1 => record.name = None,
                2 => record.created = None,
                3 => record.day = None,
                _ => record.settings = None,
            }
        }
        params.clear();
        record.push(&mut params);
        rows.push_row(params.iter().map(|param| param.value))
            .unwrap();
    }
    rows
}

fn row_of_ten(c: &mut Criterion) {
    let rows = rows();
    let mut group = c.benchmark_group("row_of_10_columns");
    group.throughput(criterion::Throughput::Elements(ROWS as u64));
    // One iteration decodes 1,000 rows: nanoseconds for a row are the
    // microseconds shown.
    group.bench_function("columns_checked_once", |b| {
        b.iter(|| {
            let rows = black_box(&rows);
            Record::check(rows.columns()).unwrap();
            for row in rows.iter() {
                black_box(known(&row).unwrap());
            }
        });
    });
    group.bench_function("each_value_checked", |b| {
        b.iter(|| {
            for row in black_box(&rows).iter() {
                black_box(checked(&row).unwrap());
            }
        });
    });
    group.finish();
}

fn numeric(c: &mut Criterion) {
    let values: [(&str, i128); 4] = [
        ("zero", 0),
        ("price_1234.56", 1_234_560_000_000_000_000_000),
        ("third", 333_333_333_333_333_333),
        ("largest", i128::MAX),
    ];
    let mut group = c.benchmark_group("numeric");
    for (name, value) in values {
        let mut out = Vec::with_capacity(64);
        group.bench_function(format!("encode/{name}"), |b| {
            b.iter(|| {
                out.clear();
                Numeric::write(black_box(value), &mut out);
                black_box(&out);
            });
        });
        let mut bytes = Vec::new();
        Numeric::write(value, &mut bytes);
        group.bench_function(format!("decode/{name}"), |b| {
            b.iter(|| Numeric::decode(black_box(&bytes)));
        });
    }
    group.finish();
}

criterion_group!(benches, row_of_ten, numeric);
criterion_main!(benches);
