//! Collecting a 1 MiB request body, by the size of the chunks it arrives in.
//! Run with `cargo bench -p ryo-http --bench body_collect`.
//!
//! The chunks are slices of one static buffer, so the figures are the cost of
//! collecting and not of reading.

use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use bytes::Bytes;
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use ryo_http::api::{Body, BodyError, BodySource};
use ryo_http::body::{Incoming, Kept};

const LEN: usize = 1 << 20;
static BYTES: [u8; LEN] = [b'x'; LEN];

struct Chunks {
    at: usize,
    size: usize,
}

impl BodySource for Chunks {
    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Bytes, BodyError>>> {
        if self.at == LEN {
            return Poll::Ready(None);
        }
        let end = (self.at + self.size).min(LEN);
        let chunk = Bytes::from_static(&BYTES[self.at..end]);
        self.at = end;
        Poll::Ready(Some(Ok(chunk)))
    }
}

fn collect(size: usize, declared: Option<u64>) -> Kept {
    let body = Body::from_source(declared, Chunks { at: 0, size });
    let mut collecting = pin!(Incoming::admit(body, LEN as u64).unwrap().collect());
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        // Pending is the turn given back to the worker.
        if let Poll::Ready(kept) = collecting.as_mut().poll(&mut cx) {
            return kept.unwrap();
        }
    }
}

fn benches(c: &mut Criterion) {
    let mut group = c.benchmark_group("collect_1_mib");
    group.throughput(Throughput::Bytes(LEN as u64));
    group.warm_up_time(Duration::from_secs(1));
    group.measurement_time(Duration::from_secs(2));
    for (name, size, declared) in [
        ("one_chunk", LEN, Some(LEN as u64)),
        ("64_kib_chunks_declared", 64 * 1024, Some(LEN as u64)),
        ("16_kib_chunks_declared", 16 * 1024, Some(LEN as u64)),
        ("16_kib_chunks", 16 * 1024, None),
        ("100_byte_chunks", 100, None),
    ] {
        assert_eq!(collect(size, declared).len(), LEN);
        group.bench_function(name, |b| b.iter(|| collect(size, declared)));
    }
    group.finish();
}

criterion_group!(collecting, benches);
criterion_main!(collecting);
