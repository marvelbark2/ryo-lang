//! The black-box bench of the T-RT-01 Bench line, written by the case
//! writer: eight scalar fields fit, header included, in at most 80 bytes.
//!
//! The line is a size bound, so this target asserts the bound on objects
//! built through the public API and, beside it, reports how long building
//! and reading such records takes (for the record, not as a bound).
//!
//! The manifest declares the target `harness = false`, so
//! `cargo bench -p ryo-rt --bench bb_record8` runs `main`, which measures
//! 200,000 records of each shape and fails if one breaks the bound. The
//! size bound itself is also held by `tests/bb_layout.rs` and
//! `tests/bb_abi.rs`, which `cargo test` runs.

use std::hint::black_box;
use std::time::{Duration, Instant};

use ryo_rt::abi::NativeCx;
use ryo_rt::abi::NewObj;
use ryo_rt::abi::testing::TestArena;
use ryo_rt::desc::{DescBuilder, DescId, DescTable, FieldDecl, Kind, TyRef};
use ryo_rt::layout::{HEADER_SIZE, Scalar};

const BOUND: usize = 80;
const NAMES: [&str; 8] = ["a", "b", "c", "d", "e", "f", "g", "h"];

/// Records of 8 scalar fields: plain `int`s, nullable `int`s, and a mix
/// of every one-word scalar kind, nullable or optional.
fn table() -> (DescTable, [DescId; 3]) {
    let mut b = DescBuilder::new();
    let record = |fields: Vec<FieldDecl>| Kind::Record {
        fields: fields.into(),
        row_of: None,
    };
    let plain = b.add(
        "Eight",
        record(
            NAMES
                .iter()
                .map(|n| FieldDecl::new(*n, TyRef::of(DescId::INT)))
                .collect(),
        ),
    );
    let nullable = b.add(
        "EightN",
        record(
            NAMES
                .iter()
                .map(|n| FieldDecl::new(*n, TyRef::nullable(DescId::INT)))
                .collect(),
        ),
    );
    let kinds = [
        DescId::BOOL,
        DescId::INT,
        DescId::FLOAT,
        DescId::TIME,
        DescId::DATE,
        DescId::DURATION,
        DescId::INT,
        DescId::FLOAT,
    ];
    let mixed = b.add(
        "EightMixed",
        record(
            NAMES
                .iter()
                .zip(kinds)
                .enumerate()
                .map(|(i, (n, d))| {
                    if i % 2 == 0 {
                        FieldDecl::new(*n, TyRef::nullable(d))
                    } else {
                        FieldDecl::optional(*n, TyRef::of(d))
                    }
                })
                .collect(),
        ),
    );
    (
        b.build().expect("the table builds"),
        [plain, nullable, mixed],
    )
}

fn value(kind: DescId, i: i64) -> Scalar {
    match kind {
        DescId::BOOL => Scalar::Bool(i % 2 == 0),
        DescId::FLOAT => Scalar::Float(i as f64 / 3.0),
        DescId::TIME => Scalar::Time(ryo_rt::layout::Time(i * 1_000_000)),
        DescId::DATE => Scalar::Date(ryo_rt::layout::Date(i as i32)),
        DescId::DURATION => Scalar::Duration(ryo_rt::layout::Duration(i)),
        _ => Scalar::Int(i),
    }
}

/// Builds `n` records of the descriptor `id`, reads every field back, and
/// returns the largest object size seen and the time taken.
fn run(t: &DescTable, id: DescId, n: usize) -> (usize, Duration) {
    let arena = TestArena::new();
    let mut host = arena.host(t);
    let mut cx = NativeCx::new(&mut host);
    let d = &t[id];
    let kinds: Vec<DescId> = d.field_decls().iter().map(|f| f.ty.desc).collect();
    let mut largest = 0;
    let start = Instant::now();
    for k in 0..n {
        let mut o = NewObj::fields(&mut cx, d).expect("a record body");
        for (i, f) in d.field_decls().iter().enumerate() {
            let j = (k + i) as i64;
            if f.ty.nullable && j % 3 == 0 {
                o.set_null(i).expect("nullable");
            } else if f.optional && j % 5 == 0 {
                o.set_absent(i).expect("optional");
            } else {
                o.set_scalar(i, value(kinds[i], j))
                    .expect("the field's kind");
            }
        }
        let obj = o.finish().expect("every field set");
        let v = obj.val();
        let mut sum = 0u64;
        for i in 0..kinds.len() {
            if let Some(s) = v.field(i).and_then(|item| item.as_scalar()) {
                sum = sum.wrapping_add(match s {
                    Scalar::Bool(b) => u64::from(b),
                    Scalar::Float(f) => f.to_bits(),
                    Scalar::Int(x) => x as u64,
                    Scalar::Time(x) => x.0 as u64,
                    Scalar::Date(x) => x.0 as u64,
                    Scalar::Duration(x) => x.0 as u64,
                    _ => 0,
                });
            }
        }
        black_box(sum);
        largest = largest.max(v.size().expect("an object has a size"));
    }
    (largest, start.elapsed())
}

/// Checks the bound on every shape, and reports the time per record.
fn measure(n: usize) {
    let (t, ids) = table();
    for id in ids {
        let (size, took) = run(&t, id, n);
        let name = t[id].name();
        assert!(size > HEADER_SIZE, "{name}: fields after the header");
        assert!(size <= BOUND, "{name}: {size} bytes, more than {BOUND}");
        let per = took.as_nanos() as f64 / n as f64;
        eprintln!("bb_record8 {name}: {size} bytes; {per:.1} ns to build and read one record");
    }
}

/// The bench proper, run by `cargo bench`.
fn main() {
    measure(200_000);
}
