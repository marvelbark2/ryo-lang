//! What a client may send to do harm: bodies of 1 MiB that would be dear to
//! read if the parser went back in them, or looked at a byte again and again.

#![forbid(unsafe_code)]

use std::hint::black_box;
use std::time::Duration;

use rustix::time::{ClockId, clock_gettime};
use ryo_codec::multipart::{BadRequest, Delimiter, MAX_HEAD, Parser};

const KIB: usize = 1 << 10;
const MIB: usize = 1 << 20;

/// The processor time of this thread for `work`: what others do meanwhile is
/// not in it.
fn cost(work: impl FnOnce()) -> Duration {
    let now = || {
        let t = clock_gettime(ClockId::ThreadCPUTime);
        Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
    };
    let start = now();
    work();
    now() - start
}

/// Whether `long` costs about what `short` does 16 times, which is for as many
/// bytes. If the time grew with their square, it would be 16 times that; the
/// line is at 5. One good round of six is enough, as a quadratic one has none.
#[track_caller]
fn costs_as_much(short: impl Fn(), long: impl Fn()) {
    let [mut some, mut one] = [Duration::MAX; 2];
    for _ in 0..6 {
        some = some.min(cost(|| (0..16).for_each(|_| short())));
        one = one.min(cost(&long));
        if one < some * 5 {
            return;
        }
    }
    panic!("16 short ones cost {some:?}, and a long one {one:?}");
}

#[test]
#[should_panic(expected = "16 short ones cost")]
fn what_is_quadratic_is_seen() {
    let work = |n: usize| {
        black_box((0..n * n).fold(0, |a, b| black_box(a ^ b)));
    };
    costs_as_much(|| work(64), || work(1024));
}

const BOUNDARY: &str = "----0123456789abcdefghijklmnopqrstuvwxyz";

fn feed(body: &[u8], chunk: usize) -> Result<(), BadRequest> {
    let content_type = format!("multipart/form-data; boundary={BOUNDARY}");
    let mut parser = Parser::new(&Delimiter::of(&content_type).unwrap());
    body.chunks(chunk).try_for_each(|chunk| parser.feed(chunk))
}

/// Reads bodies that repeat `piece` after `begin`, byte by byte and in chunks
/// of 64 KiB.
#[track_caller]
fn grows_with_the_bytes(begin: &str, piece: &str, expected: Result<(), BadRequest>) {
    let body = |len: usize| {
        let mut body = begin.as_bytes().to_vec();
        body.extend(piece.bytes().cycle().take(len));
        body
    };
    let (short, long) = (body(MIB / 16), body(MIB));
    for chunk in [1, 64 * KIB] {
        assert_eq!(feed(&long, chunk), expected);
        let read = |body: &[u8]| {
            let _ = black_box(feed(black_box(body), chunk));
        };
        costs_as_much(|| read(&short), || read(&long));
    }
}

/// Before the first part, in a text and in a file.
#[track_caller]
fn grows_everywhere(piece: &str) {
    let head = format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=a");
    let begins = [
        String::new(),
        format!("{head}\r\n\r\n"),
        format!("{head}; filename=b\r\n\r\n"),
    ];
    for begin in begins {
        grows_with_the_bytes(&begin, piece, Ok(()));
    }
}

#[test]
fn nothing_but_cr() {
    grows_everywhere("\r");
}

#[test]
fn delimiters_without_their_last_character() {
    grows_everywhere(&format!("\r\n--{}", &BOUNDARY[..BOUNDARY.len() - 1]));
}

#[test]
fn nothing_but_the_begin_of_delimiters() {
    grows_everywhere("\r\n--");
    // Where the search looks twice at each place.
    grows_everywhere("\r-");
}

#[test]
fn one_head_without_an_end() {
    let begin = format!("--{BOUNDARY}\r\nX: ");
    grows_with_the_bytes(&begin, "x", Err(BadRequest::HeadTooLong));
}

/// The dearest lines that a head can have: as long as it may be, and many.
#[test]
fn heads_that_are_as_long_as_they_may_be() {
    let forms = |lens: usize, line: &dyn Fn(usize) -> String| {
        let head = format!("--{BOUNDARY}\r\n{}\r\n\r\n\r\n", line(lens));
        head.repeat(MAX_HEAD / lens * 4)
    };
    let name = "Content-Disposition: form-data; name=\"";
    let quotes = |len: usize| format!("{name}{}\"", "\\\"".repeat((len - 80) / 2));
    let params = |len: usize| format!("{name}\"{}", ";a=b".repeat((len - 80) / 4));
    let empty = |len: usize| format!("{name}\"{}", "; ".repeat((len - 80) / 2));
    let lines = |len: usize| format!("{name}\"{}", "\r\na:".repeat((len - 80) / 4));
    let all: [&dyn Fn(usize) -> String; 4] = [&quotes, &params, &empty, &lines];
    for line in all {
        // As many bytes in heads of 1 KiB and of 16 KiB.
        let (short, long) = (forms(KIB, line), forms(MAX_HEAD, line));
        for chunk in [1, 64 * KIB] {
            assert_eq!(feed(short.as_bytes(), chunk), Ok(()));
            assert_eq!(feed(long.as_bytes(), chunk), Ok(()));
            let read = |body: &str, times: usize| {
                for _ in 0..times {
                    let _ = black_box(feed(black_box(body).as_bytes(), chunk));
                }
            };
            costs_as_much(|| read(&short, 1), || read(&long, 16));
        }
    }
}
