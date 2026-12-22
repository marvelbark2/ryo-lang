//! Compressing a 16 KiB JSON response, a 64 KiB HTML response and a 1 MiB
//! stream with each coding, at the level the crate uses, and the texts that
//! take the encoders longest. Prints the size of each result, and the longest
//! poll of each stream. Run with
//! `cargo bench -p ryo-http --bench compress_responses`.

use std::fmt::Write;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use bytes::Bytes;
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use ryo_http::api::{
    BodyStream, ChunkStream, HeaderList, HeaderName, HeaderValue, Method, Response, ResponseBody,
    Status, StreamError,
};
use ryo_http::compress::{AcceptEncoding, Coding, compress};

/// A small generator with a fixed seed: the bodies are the same on every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 16) % n as u64) as usize
    }

    /// A word, the first ones of the list more often, as in a real text.
    fn word(&mut self) -> &'static str {
        let words = WORDS.len();
        WORDS[self.below(words) * self.below(words) / words]
    }

    fn words(&mut self, at_least: usize, spread: usize) -> String {
        let n = at_least + self.below(spread);
        let words: Vec<_> = (0..n).map(|_| self.word()).collect();
        words.join(" ")
    }
}

const WORDS: [&str; 120] = [
    "the",
    "of",
    "and",
    "to",
    "in",
    "is",
    "that",
    "for",
    "it",
    "as",
    "was",
    "with",
    "be",
    "by",
    "on",
    "not",
    "but",
    "at",
    "are",
    "this",
    "have",
    "from",
    "or",
    "had",
    "an",
    "they",
    "which",
    "one",
    "you",
    "were",
    "all",
    "there",
    "would",
    "their",
    "been",
    "when",
    "will",
    "no",
    "more",
    "if",
    "out",
    "so",
    "up",
    "what",
    "about",
    "into",
    "than",
    "can",
    "only",
    "other",
    "new",
    "some",
    "could",
    "time",
    "these",
    "two",
    "may",
    "then",
    "do",
    "first",
    "any",
    "like",
    "now",
    "over",
    "such",
    "even",
    "most",
    "made",
    "after",
    "also",
    "many",
    "before",
    "must",
    "through",
    "page",
    "button",
    "server",
    "client",
    "request",
    "response",
    "timeout",
    "retry",
    "release",
    "branch",
    "review",
    "comment",
    "label",
    "status",
    "priority",
    "project",
    "milestone",
    "regression",
    "crash",
    "memory",
    "database",
    "query",
    "index",
    "migration",
    "schema",
    "session",
    "header",
    "payload",
    "stream",
    "upload",
    "download",
    "image",
    "theme",
    "layout",
    "keyboard",
    "shortcut",
    "search",
    "filter",
    "export",
    "import",
    "email",
    "notification",
    "queue",
    "worker",
    "cache",
    "limit",
];

fn json(len: usize) -> Vec<u8> {
    let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
    let mut out = String::from("{\"items\":[");
    for number in 1000.. {
        if out.len() >= len {
            break;
        }
        let (title, body) = (dice.words(4, 7), dice.words(8, 30));
        write!(
            out,
            "{{\"id\":{},\"number\":{number},\"title\":\"{title}\",\"body\":\"{body}\",\
             \"state\":\"{}\",\"created_at\":\"2026-{:02}-{:02}T{:02}:{:02}:00Z\",\
             \"votes\":{},\"labels\":[\"{}\",\"{}\"],\"closed_at\":null}},",
            dice.below(1 << 40),
            ["open", "closed", "blocked"][dice.below(3)],
            1 + dice.below(12),
            1 + dice.below(28),
            dice.below(24),
            dice.below(60),
            dice.below(500),
            dice.word(),
            dice.word(),
        )
        .unwrap();
    }
    out.truncate(len);
    out.into_bytes()
}

fn html(len: usize) -> Vec<u8> {
    let mut dice = Dice(0x2545_F491_4F6C_DD1D);
    let mut out = String::from(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Issues</title>\
         </head><body><main class=\"mx-auto max-w-4xl p-6\"><ul class=\"divide-y\">",
    );
    for number in 1000.. {
        if out.len() >= len {
            break;
        }
        let (title, body) = (dice.words(4, 7), dice.words(8, 30));
        write!(
            out,
            "<li class=\"flex items-start gap-4 py-4\" id=\"issue-{number}\">\
             <a class=\"font-medium text-gray-900 hover:underline\" href=\"/issues/{number}\">\
             {title}</a><p class=\"mt-1 text-sm text-gray-600\">{body}</p>\
             <span class=\"text-xs text-gray-400\">#{number} opened by {} on {} May</span>\
             <span class=\"rounded bg-gray-100 px-2 py-1 text-xs\">{}</span></li>",
            dice.word(),
            1 + dice.below(28),
            ["open", "closed", "blocked"][dice.below(3)],
        )
        .unwrap();
    }
    out.truncate(len);
    out.into_bytes()
}

/// A text whose repeats are too short to pay: the bytes of `fixed`, which
/// never change, before each byte drawn from `alphabet`.
fn hostile(len: usize, fixed: &[u8], alphabet: &[u8]) -> Vec<u8> {
    let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
    let mut out = Vec::with_capacity(len + fixed.len());
    while out.len() < len {
        out.extend_from_slice(fixed);
        out.push(alphabet[dice.below(alphabet.len())]);
    }
    out.truncate(len);
    out
}

/// A body in chunks of 16 KiB.
struct Chunks(Bytes);

impl ChunkStream for Chunks {
    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        if self.0.is_empty() {
            return Poll::Ready(None);
        }
        let chunk = self.0.split_to(self.0.len().min(16 * 1024));
        Poll::Ready(Some(Ok(chunk)))
    }
}

fn response(media: &'static str, body: ResponseBody, coding: Coding) -> Response {
    let mut headers = HeaderList::new();
    headers
        .append(
            HeaderName::from_static("content-type"),
            HeaderValue::from_static(media),
        )
        .unwrap();
    let response = Response::new(Status::OK, headers, body).unwrap();
    let accept = AcceptEncoding::from_fields([coding.token().as_bytes()]);
    let response = compress(response, Method::Get, accept);
    assert!(response.headers().get("content-encoding").is_some());
    response
}

/// The coded length, and the longest poll.
fn drain(body: ResponseBody) -> (usize, Duration) {
    let ResponseBody::Stream(mut stream) = body else {
        panic!("a stream stays one")
    };
    let mut cx = Context::from_waker(Waker::noop());
    let (mut len, mut longest) = (0, Duration::ZERO);
    loop {
        let start = Instant::now();
        let poll = stream.poll_chunk(&mut cx);
        longest = longest.max(start.elapsed());
        match poll {
            Poll::Pending => {}
            Poll::Ready(None) => return (len, longest),
            Poll::Ready(Some(chunk)) => len += chunk.unwrap().len(),
        }
    }
}

fn benches(c: &mut Criterion) {
    for (name, media, original) in [
        ("json_16_kib", "application/json", json(16 * 1024)),
        ("html_64_kib", "text/html", html(64 * 1024)),
    ] {
        let original = Bytes::from(original);
        let mut group = c.benchmark_group(name);
        group.throughput(Throughput::Bytes(original.len() as u64));
        group.warm_up_time(Duration::from_secs(1));
        group.measurement_time(Duration::from_secs(2));
        for coding in Coding::ALL {
            let coded = || response(media, ResponseBody::Full(original.clone()), coding);
            let size = coded().body().len().unwrap();
            println!("{name} {coding}: {size} bytes");
            group.bench_function(coding.token(), |b| b.iter(coded));
        }
        group.finish();
    }

    let original = Bytes::from(json(1 << 20));
    let mut group = c.benchmark_group("json_1_mib_stream");
    group.throughput(Throughput::Bytes(original.len() as u64));
    group.sample_size(20);
    group.warm_up_time(Duration::from_secs(1));
    group.measurement_time(Duration::from_secs(2));
    for coding in Coding::ALL {
        for (shape, long) in [("chunks", false), ("bytes", true)] {
            let coded = || {
                let body = if long {
                    ResponseBody::Full(original.clone())
                } else {
                    ResponseBody::Stream(BodyStream::new(Chunks(original.clone())))
                };
                drain(response("application/json", body, coding).into_parts().1)
            };
            // The best of a few, so that a pause of the machine is not taken
            // for a long poll.
            let longest = (0..10).map(|_| coded().1).min().unwrap();
            println!(
                "json_1_mib_stream {coding} ({shape}): {} bytes, longest poll {longest:?}",
                coded().0
            );
            group.bench_function(format!("{coding}_{shape}"), |b| b.iter(coded));
        }
    }
    group.finish();

    let any: Vec<u8> = (0..=u8::MAX).collect();
    for (name, fixed, alphabet) in [
        ("hex", &b""[..], &b"0123456789abcdef"[..]),
        ("four_letters", b"", b"ACGT"),
        ("one_byte_in_four", b"abc", &any),
    ] {
        let short = Bytes::from(hostile(64 * 1024, fixed, alphabet));
        let long = Bytes::from(hostile(1 << 20, fixed, alphabet));
        let mut group = c.benchmark_group(format!("{name}_64_kib"));
        group.throughput(Throughput::Bytes(short.len() as u64));
        group.sample_size(20);
        group.warm_up_time(Duration::from_millis(500));
        group.measurement_time(Duration::from_secs(1));
        for coding in Coding::ALL {
            let coded = || response("text/plain", ResponseBody::Full(long.clone()), coding);
            let longest = (0..10).map(|_| drain(coded().into_parts().1).1).min();
            println!(
                "{name}_1_mib {coding}: longest poll {:?}",
                longest.expect("ten runs")
            );
            let coded = || response("text/plain", ResponseBody::Full(short.clone()), coding);
            group.bench_function(coding.token(), |b| b.iter(coded));
        }
        group.finish();
    }
}

criterion_group!(compressing, benches);
criterion_main!(compressing);
