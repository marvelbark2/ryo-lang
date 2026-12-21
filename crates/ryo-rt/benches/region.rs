//! The Bench line of T-RT-02, for the record: allocating and releasing a
//! 64-byte object (bound: 20 ns), and releasing a region of 1, 1,000 and
//! 1,000,000 objects (bound: independent of the number of objects).
//!
//! - `alloc_release_64/new_obj`: a record of six optional `int` fields (64
//!   bytes with its header) made through the safe path ([`NewObj::fields`]
//!   on a [`RegionHost`]) and dropped, which gives its block back to its
//!   size class.
//! - `alloc_release_64/raw`: the same through [`Region::alloc`] and
//!   [`Owned::from_raw`]: the allocator's floor.
//! - `region_release/N`: dropping a region that holds `N` live 64-byte
//!   objects. Release returns the region's chunks; it does not visit
//!   objects, so its cost follows the number of chunks (one per MiB once
//!   they have grown), not the number of objects.
//! - `region_release/system_free/N`: the baseline for the line above:
//!   freeing, with no region involved, buffers of the sizes of the chunks
//!   that region took, each written once as the region's objects write
//!   them. What is left of `region_release/N` over this is the region's
//!   own work; the rest is the system allocator giving pages back.
//!
//! Run it with `cargo bench -p ryo-rt --bench region`. Figures from any
//! machine but the reference one are labelled local.

#![warn(clippy::undocumented_unsafe_blocks)]

use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use ryo_rt::abi::{NewObj, Owned};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, FieldDecl, Kind, TyRef, TypeDesc};
use ryo_rt::region::{CHUNK_MAX, FIRST_CHUNK, Region, RegionHost};

/// A table with one record type of six optional `int` fields.
fn table() -> (DescTable, DescId) {
    let mut b = DescBuilder::new();
    let fields: Vec<FieldDecl> = ["a", "b", "c", "d", "e", "f"]
        .into_iter()
        .map(|n| FieldDecl::optional(n, TyRef::of(DescId::INT)))
        .collect();
    let id = b.add(
        "Six",
        Kind::Record {
            fields: fields.into(),
            row_of: None,
        },
    );
    (b.build().expect("a valid table"), id)
}

fn alloc_release(c: &mut Criterion) {
    let (descs, id) = table();
    let desc = &descs[id];
    let size = desc.fields_layout().expect("a record").size() as usize;
    assert_eq!(size, 64, "the bench needs a 64-byte object");

    let mut g = c.benchmark_group("alloc_release_64");
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    g.bench_function("new_obj", |b| {
        b.iter(|| {
            let o = NewObj::fields(&mut cx, desc)
                .and_then(NewObj::finish)
                .expect("a record of optional fields");
            drop(black_box(o));
        })
    });
    g.bench_function("raw", |b| {
        b.iter(|| {
            let p = region.alloc(desc, size);
            // SAFETY: `alloc` returns a fresh object of `desc` with one
            // count, zeroed after its header: a record of optional fields
            // with none present, well formed; its count is taken over here.
            let o = unsafe { Owned::from_raw(p) };
            drop(black_box(o));
        })
    });
    g.finish();
}

/// A region holding `n` 64-byte objects of `desc`.
fn filled(desc: &TypeDesc, n: usize) -> Region {
    let region = Region::new();
    for _ in 0..n {
        black_box(region.alloc(desc, 64));
    }
    region
}

/// The sizes of the chunks a region holding `n` 64-byte objects takes
/// from the system, checked against the region's own figures.
fn chunk_sizes(desc: &TypeDesc, n: usize) -> Vec<usize> {
    let stats = filled(desc, n).stats();
    let mut sizes = Vec::new();
    let mut next = FIRST_CHUNK;
    while sizes.iter().sum::<usize>() < stats.chunk_bytes {
        sizes.push(next);
        next = (next * 2).min(CHUNK_MAX);
    }
    assert_eq!(
        (sizes.len(), sizes.iter().sum::<usize>()),
        (stats.chunks, stats.chunk_bytes),
        "chunks double from the first size up to the largest"
    );
    sizes
}

fn region_release(c: &mut Criterion) {
    let (descs, id) = table();
    let desc = &descs[id];
    let mut g = c.benchmark_group("region_release");
    for n in [1usize, 1_000, 1_000_000] {
        if n == 1_000_000 {
            g.sample_size(10);
        }
        g.bench_function(n.to_string(), |b| {
            b.iter_batched(|| filled(desc, n), drop, BatchSize::PerIteration)
        });
        let sizes = chunk_sizes(desc, n);
        g.bench_function(format!("system_free/{n}"), |b| {
            b.iter_batched(
                || {
                    sizes
                        .iter()
                        .map(|&size| vec![1u8; size].into_boxed_slice())
                        .collect::<Vec<_>>()
                },
                drop,
                BatchSize::PerIteration,
            )
        });
    }
    g.finish();
}

criterion_group!(benches, alloc_release, region_release);
criterion_main!(benches);
