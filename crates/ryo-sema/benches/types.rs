//! Interning and comparing types costs the same however many there are.
//!
//! Two tables hold 1,000 and 1,000,000 record types of four fields, and three
//! operations are timed on each: interning a type again, comparing the
//! identities of two types, and interning a list of a type again. For each,
//! the time in the large table may be at most [`FACTOR`] times that in the
//! small one, or the binary panics and `cargo bench` fails.
//!
//! The work is the same in both tables. What differs is the memory it
//! touches: the small table lies in the first cache levels, the large one
//! takes 145 MiB, so a lookup in it misses the cache for its slot, its entry
//! and its fields, and mostly the TLB as well. That is a constant, and the
//! factor leaves room for it. Other programs take the caches away, which
//! the large table feels more, so the runs among few and among many types
//! alternate, the best of each counts, and a factor that is too large is
//! measured again before it fails the bench. A cost that grows slowly, as
//! with a tree, could hide in the room that is left. So what one lookup does
//! is counted, too: `probes_do_not_grow` in `src/ty/table.rs`.
//!
//! Run with `cargo bench -p ryo-sema --bench types`.

#![forbid(unsafe_code)]

use criterion::{Criterion, criterion_group, criterion_main};
use ryo_sema::ty::{Field, Ty, Types};
use std::hint::black_box;
use std::thread::sleep;
use std::time::{Duration, Instant};

const SMALL: usize = 1_000;
const LARGE: usize = 1_000_000;

/// How much longer an operation may take among a million types.
const FACTOR: f64 = 15.0;

/// How many operations one timed run does, on types spread over the table.
const BATCH: usize = 20_000;

/// The best of this many runs counts.
const RUNS: usize = 25;

/// How often an operation is measured before its factor counts as too large.
const ATTEMPTS: usize = 4;

/// How long the machine gets between two attempts.
const PAUSE: Duration = Duration::from_secs(2);

/// What is timed; the number keeps the work from being left out.
type Operation = fn(&mut Table) -> usize;

struct Table {
    types: Types,
    fields: Vec<[Field; 4]>,
    interned: Vec<Ty>,
    /// The places of the types used, in an order without a pattern.
    order: Vec<u32>,
}

fn table(count: usize) -> Table {
    let mut types = Types::new();
    let names: Vec<_> = (0..1000).map(|n| types.name(&format!("f{n:03}"))).collect();
    let (y, z) = (types.name("y"), types.name("z"));
    let scalars = [Ty::INT, Ty::STR, Ty::BOOL, Ty::DECIMAL];
    let fields: Vec<[Field; 4]> = (0..count)
        .map(|n| {
            let (a, b) = (n % 1000, n / 1000);
            [
                Field::required(z, scalars[a % 4]),
                Field::optional(names[a], Ty::STR),
                Field::required(names[(a + 1 + b % 499) % 1000], scalars[b / 499 % 4]),
                Field::required(y, Ty::TIME),
            ]
        })
        .collect();
    let interned: Vec<Ty> = fields.iter().map(|f| types.record(f)).collect();
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let order: Vec<u32> = (0..BATCH)
        .map(|_| {
            // SplitMix64.
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut x = state;
            x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            x ^= x >> 31;
            u32::try_from(x % count as u64).expect("a place in the table")
        })
        .collect();
    for &n in &order {
        types.list(interned[n as usize]);
    }
    Table {
        types,
        fields,
        interned,
        order,
    }
}

fn intern_again(table: &mut Table) -> usize {
    let mut found = 0;
    for &n in &table.order {
        let ty = table.types.record(&table.fields[n as usize]);
        found += usize::from(ty == table.interned[n as usize]);
    }
    found
}

fn intern_list_again(table: &mut Table) -> usize {
    let mut found = 0;
    for &n in &table.order {
        let ty = table.types.list(table.interned[n as usize]);
        found += usize::from(ty != Ty::ERROR);
    }
    found
}

fn compare(table: &mut Table) -> usize {
    let mut same = 0;
    for pair in table.order.windows(2) {
        let (a, b) = (
            table.interned[pair[0] as usize],
            table.interned[pair[1] as usize],
        );
        same += usize::from(table.types.same(a, b));
    }
    same
}

/// Nanoseconds that one operation takes in a run.
fn once(table: &mut Table, run: Operation) -> f64 {
    let start = Instant::now();
    black_box(run(black_box(table)));
    start.elapsed().as_secs_f64() / BATCH as f64 * 1e9
}

/// Nanoseconds for one operation in the small table and in the large one: the
/// best run of each.
fn best(small: &mut Table, large: &mut Table, run: Operation) -> (f64, f64) {
    (0..RUNS).fold((f64::MAX, f64::MAX), |(few, many), _| {
        (few.min(once(small, run)), many.min(once(large, run)))
    })
}

/// Whether the operation costs the same in both tables, but for [`FACTOR`].
fn is_constant(small: &mut Table, large: &mut Table, name: &str, run: Operation) -> bool {
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            sleep(PAUSE);
        }
        let (few, many) = best(small, large, run);
        let factor = many / few;
        eprintln!(
            "types: {name}: {few:.1} ns among {SMALL}, {many:.1} ns among {LARGE}, factor {factor:.1} (at most {FACTOR})"
        );
        if factor <= FACTOR {
            return true;
        }
    }
    false
}

fn constant_time(c: &mut Criterion) {
    let (mut small, mut large) = (table(SMALL), table(LARGE));
    assert_eq!(intern_again(&mut small), BATCH);
    assert_eq!(intern_again(&mut large), BATCH);
    let operations: [(&str, Operation); 3] = [
        ("intern_record_again", intern_again),
        ("intern_list_again", intern_list_again),
        ("compare", compare),
    ];
    let mut failed = Vec::new();
    for (name, run) in operations {
        if !is_constant(&mut small, &mut large, name, run) {
            failed.push(name);
        }
    }
    assert!(
        failed.is_empty(),
        "the cost grows with the table by more than {FACTOR}: {failed:?}"
    );
    let mut group = c.benchmark_group("types");
    for (name, run) in operations {
        group.bench_function(format!("{name}/{SMALL}"), |b| b.iter(|| run(&mut small)));
        group.bench_function(format!("{name}/{LARGE}"), |b| b.iter(|| run(&mut large)));
    }
    group.finish();
}

criterion_group!(benches, constant_time);
criterion_main!(benches);
