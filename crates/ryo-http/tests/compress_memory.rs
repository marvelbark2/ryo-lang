//! What a coded stream holds while its client does not read: the state of its
//! encoder, however much of the body has passed. In a test binary of its own,
//! because the measure is the whole process.

#![cfg(target_os = "linux")]

#[path = "compress_codings.rs"]
mod codings;
mod common;

use std::rc::Rc;
use std::task::{Context, Poll};

use bytes::Bytes;
use codings::{Noise, response};
use common::block_on;
use ryo_http::api::{BodyStream, ChunkStream, Method, ResponseBody, StreamError};
use ryo_http::compress::{AcceptEncoding, Coding, compress};

/// 48 different chunks of 16 KiB, half noise and half text, over and over.
struct Endless {
    chunks: Rc<Vec<Bytes>>,
    next: usize,
}

impl Endless {
    fn chunks() -> Rc<Vec<Bytes>> {
        let mut noise = Noise::default();
        let chunk = |_| {
            let mut chunk = noise.take(8 * 1024);
            chunk.extend_from_slice(&codings::json(8 * 1024));
            Bytes::from(chunk)
        };
        Rc::new((0..48).map(chunk).collect())
    }
}

impl ChunkStream for Endless {
    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        let chunk = self.chunks[self.next % self.chunks.len()].clone();
        self.next += 1;
        Poll::Ready(Some(Ok(chunk)))
    }
}

fn resident_kib() -> i64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmRSS:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[test]
fn a_stalled_coded_stream_holds_its_encoder_and_no_more() {
    const STREAMS: i64 = 24;
    let chunks = Endless::chunks();
    // The figures of the module's page, with a tenth on top for the
    // allocator.
    for (coding, most_kib) in [
        (Coding::Zstd, 700),
        (Coding::Gzip, 400),
        (Coding::Brotli, 1850),
    ] {
        let start = || {
            let endless = Endless {
                chunks: chunks.clone(),
                next: 0,
            };
            let body = ResponseBody::Stream(BodyStream::new(endless));
            let r = response(200, &[("content-type", "text/plain")], body);
            let accept = AcceptEncoding::from_fields([coding.token().as_bytes()]);
            match compress(r, Method::Get, accept).into_parts().1 {
                ResponseBody::Stream(stream) => stream,
                other => panic!("{other:?}"),
            }
        };
        let advance = |stream: &mut BodyStream, chunks: usize| {
            for _ in 0..chunks {
                block_on(stream.chunk()).unwrap().unwrap();
            }
        };
        // One stream first, so that what the thread keeps is not counted.
        advance(&mut start(), 8);
        let before = resident_kib();
        let mut streams: Vec<_> = (0..STREAMS).map(|_| start()).collect();
        for stream in &mut streams {
            advance(stream, 16);
        }
        let early = (resident_kib() - before) / STREAMS;
        for stream in &mut streams {
            advance(stream, 32);
        }
        let late = (resident_kib() - before) / STREAMS;
        println!("{coding}: {early} KiB a stream after 256 KiB, {late} KiB after 768 KiB");
        assert!(late <= most_kib * 11 / 10, "{coding}: {late} KiB");
        assert!(late <= early + early / 10 + 16, "{coding}: it grows");
        drop(streams);
    }
}
