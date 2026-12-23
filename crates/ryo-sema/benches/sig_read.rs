//! The signature reader (task T-SL-07): the time to read one entry of the
//! library, one with a choice, and all of them, and to index the library.
//!
//! Every pass reads afresh: what [`Signatures`] keeps is dropped, so no pass
//! measures a lookup. The figures are for a reader; nothing is asserted.
//!
//! Run with `cargo bench -p ryo-sema --bench sig_read`.

#![forbid(unsafe_code)]

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use ryo_sema::sig::{Signatures, check_overloads};
use ryo_sig::{Entry, EntryId, Function, Library, std_library};
use std::hint::black_box;

/// The first function of the library that `wanted` accepts.
fn first(library: &Library<'static>, wanted: impl Fn(&Function<'_>) -> bool) -> EntryId<'static> {
    library
        .entries()
        .find_map(|(id, entry)| match entry {
            Entry::Function(f) if wanted(f) => Some(id),
            _ => None,
        })
        .expect("the library has such a function")
}

fn sig_read(c: &mut Criterion) {
    let library = std_library().expect("the library is well formed");
    let mut group = c.benchmark_group("sig_read");

    // Two parameters and a result, as most functions have.
    let one = first(library, |f| f.full_name() == "split");
    let choice = first(library, |f| f.full_name() == "hmac_sha256");
    for (name, id) in [("one entry", one), ("one entry with a choice", choice)] {
        let line = library.entry(id).expect("it was found").declaration();
        group.throughput(Throughput::Bytes(line.len() as u64));
        group.bench_function(name, |b| {
            // The index is built before the clock starts, and dropped after
            // it stops.
            b.iter_batched_ref(
                || Signatures::new(library),
                |read| black_box(read.signature(id)).is_some(),
                BatchSize::SmallInput,
            );
        });
    }

    let entries = library.entries().count() as u64;
    group.throughput(Throughput::Elements(entries));
    group.bench_function("the index of the library", |b| {
        b.iter(|| Signatures::new(black_box(library)));
    });
    group.bench_function("the whole library", |b| {
        b.iter_batched_ref(
            || Signatures::new(library),
            |read| {
                let signatures = read.signatures().filter(|(_, s)| s.is_ok()).count();
                signatures + read.definitions().filter(|(_, d)| d.is_ok()).count()
            },
            BatchSize::SmallInput,
        );
    });
    group.bench_function("the overloads of the library", |b| {
        b.iter(|| check_overloads(black_box(library)));
    });
    group.finish();
}

criterion_group!(benches, sig_read);
criterion_main!(benches);
