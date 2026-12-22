//! Message boundaries: messages in pieces, and lengths that lie.

use std::future::poll_fn;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use ryo_pg::api::{ErrorKind, Flight, FlightReply, MAX_MESSAGE_LEN, Params, StepOutcome, TxStatus};
use ryo_pg::conn::{Conn, Unprepared};

use super::server::{
    KEY, accept, be, command, described, error, greeting, message, ready, row, select, serve,
    serve_all,
};
use super::{connect, one, open, statement};

/// Long enough, most of the time, for the client to take the first piece of
/// a login by itself.
const PAUSE: Duration = Duration::from_micros(300);

fn flight() -> Flight {
    let mut flight = Flight::new();
    let none = Params::new();
    flight.execute(&statement("SELECT", 0), &none).unwrap();
    flight.execute(&statement("UPDATE", 0), &none).unwrap();
    flight
}

fn answer() -> Vec<u8> {
    [
        super::server::parsed(),
        super::server::bound(),
        described(&[("a", 25), ("b", 17)]),
        row(&[Some(b"one"), None]),
        error(b'N', "NOTICE", "00000", "a notice in the middle"),
        row(&[Some(b""), Some(&[0; 20])]),
        super::server::complete("SELECT 2"),
        command("UPDATE 3"),
        ready(b'I'),
    ]
    .concat()
}

/// Runs a flight and tells the server through `rest` when the first `cut`
/// bytes of the answer were read.
async fn run_cut(conn: &mut Conn, flight: &Flight, cut: usize, rest: &Sender<()>) -> FlightReply {
    let start = conn.traffic().bytes_in;
    let mut pending = conn.send(flight, &mut Unprepared);
    let mut waiting = true;
    poll_fn(|cx| {
        let polled = conn.poll_reply(cx, &mut pending);
        if waiting && conn.traffic().bytes_in - start >= cut as u64 {
            waiting = false;
            rest.send(()).unwrap();
        }
        polled
    })
    .await
}

#[tokio::test]
async fn a_reply_in_two_pieces_is_the_reply_wherever_it_is_cut() {
    let answer = answer();
    let len = answer.len();
    let (rest, first_was_read) = channel();
    let server = serve(move |mut peer| {
        peer.log_in();
        for cut in 0..=len {
            assert_eq!(peer.until_sync(), "PBDEPBDES");
            peer.send(&answer[..cut]);
            first_was_read.recv().unwrap();
            peer.send(&answer[cut..]);
        }
        peer.expect_end();
    });
    let mut conn = open(&server).await;
    let flight = flight();
    let whole = run_cut(&mut conn, &flight, 0, &rest).await;
    assert!(whole.is_ok(), "{whole:?}");
    let first = whole.results()[0].rows();
    assert_eq!(first.len(), 2);
    assert_eq!(first.row(0).unwrap().get(0), Some(&b"one"[..]));
    assert_eq!(first.row(0).unwrap().get(1), None);
    assert_eq!(first.row(1).unwrap().get(0), Some(&b""[..]));
    assert_eq!(first.row(1).unwrap().get(1), Some(&[0; 20][..]));
    assert_eq!(whole.results()[1].affected(), Some(3));
    for cut in 1..=len {
        let before = conn.traffic().reads;
        let reply = run_cut(&mut conn, &flight, cut, &rest).await;
        assert_eq!(reply, whole, "cut at {cut}");
        let pieces = if cut < len { 2 } else { 1 };
        assert!(conn.traffic().reads - before >= pieces, "cut at {cut}");
    }
    drop(conn);
    server.finish();
}

#[tokio::test]
async fn a_login_in_two_pieces_is_the_login_wherever_it_is_cut() {
    let whole = greeting();
    let len = whole.len();
    let server = serve_all(move |listener| {
        for cut in 0..len {
            let mut peer = accept(listener);
            peer.startup();
            peer.send(&whole[..cut]);
            std::thread::sleep(PAUSE);
            peer.send(&whole[cut..]);
        }
    });
    for cut in 0..len {
        let conn = connect(&server.url()).await.unwrap();
        assert_eq!(
            conn.backend_key().unwrap().process_id(),
            KEY.0,
            "cut at {cut}"
        );
        assert_eq!(conn.server_version(), Some("17.4 (scripted)"));
    }
    server.finish();
}

/// Every type of message a server sends.
const TYPES: &[u8] = b"RKZSEN123CDTtnIsAGHWdcVv";

/// A header is enough: the server sends five bytes and waits, and the client
/// must not.
#[tokio::test]
async fn a_length_that_cannot_be_is_refused_from_the_header() {
    let mut headers = Vec::new();
    for tag in TYPES {
        for len in [i32::MIN, -1, 0, 1, 3, MAX_MESSAGE_LEN as i32 + 1, i32::MAX] {
            headers.push((*tag, len));
        }
    }
    // The short kinds have a smaller limit.
    headers.extend(b"RKZ123CnIsGHWcVv".iter().map(|tag| (*tag, 30_001)));
    let sent = headers.clone();
    let server = serve_all(move |listener| {
        for (tag, len) in sent {
            let mut peer = accept(listener);
            peer.log_in();
            peer.until_sync();
            peer.send(&[&[tag][..], &be(len)].concat());
            peer.expect_end();
        }
    });
    for (tag, len) in headers {
        let mut conn = open(&server).await;
        let reply = conn.run(&one("SELECT")).await;
        let failure = reply.failure().unwrap();
        let what = format!("{} {len}: {failure:?}", char::from(tag));
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{what}");
        assert!(
            failure
                .error()
                .message()
                .contains(&format!("announces {len} bytes")),
            "{what}"
        );
        assert!(
            failure.is_in_doubt() && reply.status() == TxStatus::Broken,
            "{what}"
        );
        assert!(conn.is_broken());
    }
    server.finish();
}

/// The longest message that is believed is waited for.
#[tokio::test]
async fn the_longest_length_is_accepted() {
    for tag in *b"DTENAtS" {
        let server = serve(move |mut peer| {
            peer.log_in();
            peer.until_sync();
            peer.send(&[&[tag][..], &be(MAX_MESSAGE_LEN as i32), b"some of it"].concat());
        });
        let mut conn = open(&server).await;
        let reply = conn.run(&one("SELECT")).await;
        let text = reply.failure().unwrap().error().message().to_owned();
        assert!(text.contains("in the middle of a message"), "{text}");
        server.finish();
    }
}

/// Bodies that do not fit their type, and types that do not exist.
#[tokio::test]
async fn a_malformed_message_ends_the_connection() {
    let before = [super::server::parsed(), super::server::bound()].concat();
    let columns = [&before[..], &described(&[("n", 20)])].concat();
    let bad: Vec<(&str, &[u8], Vec<u8>)> = vec![
        ("an unknown type", &[], message(b'x', &[])),
        ("the type 0", &[], message(0, &[])),
        ("ParseComplete with a body", &[], message(b'1', &[0])),
        ("columns without a count", &before, message(b'T', &[0])),
        (
            "fewer columns than counted",
            &before,
            message(b'T', &[0, 1]),
        ),
        (
            "a column cut off",
            &before,
            message(b'T', b"\0\x01name\0\0\0"),
        ),
        ("more than the columns", &before, message(b'T', &[0, 0, 0])),
        ("a column's name that is not UTF-8", &before, {
            let mut columns = described(&[("n", 20)]);
            columns[7] = 0xFF;
            columns
        }),
        ("a row without a count", &columns, message(b'D', &[0])),
        ("a row of two for one column", &columns, row(&[None, None])),
        ("a row of none for one column", &columns, row(&[])),
        (
            "a value cut off",
            &columns,
            message(b'D', b"\0\x01\0\0\0\x08abc"),
        ),
        (
            "a value of length -2",
            &columns,
            message(b'D', b"\0\x01\xff\xff\xff\xfe"),
        ),
        (
            "more than the row",
            &columns,
            message(b'D', b"\0\x01\0\0\0\0x"),
        ),
        (
            "a tag without its end",
            &columns,
            message(b'C', b"SELECT 0"),
        ),
        ("two tags", &columns, message(b'C', b"SELECT 0\0SELECT 0\0")),
        ("an error without its end", &[], message(b'E', b"SERROR\0")),
        (
            "an error without a code",
            &[],
            message(b'E', b"SERROR\0VERROR\0Mtext\0\0"),
        ),
        (
            "an error without a severity",
            &[],
            message(b'E', b"C42601\0Mtext\0\0"),
        ),
        ("a status that is none", &[], message(b'Z', b"X")),
        ("two statuses", &[], message(b'Z', b"II")),
        (
            "a notification cut off",
            &[],
            message(b'A', b"\0\0\0\x01channel\0payload"),
        ),
        (
            "a setting without a value",
            &[],
            message(b'S', b"TimeZone\0"),
        ),
    ];
    for (what, first, last) in bad {
        // What comes after it would be right if the bad one were passed over.
        let script = [first, &last, &select(&[1]), &ready(b'I')].concat();
        let server = serve(move |mut peer| {
            peer.log_in();
            peer.until_sync();
            peer.send(&script);
            assert_eq!(peer.message(), None);
        });
        let mut conn = open(&server).await;
        let reply = conn.run(&one("SELECT")).await;
        assert_eq!(reply.outcome(0), StepOutcome::InDoubt, "{what}: {reply:?}");
        assert_eq!(reply.status(), TxStatus::Broken, "{what}");
        assert!(conn.is_broken(), "{what}");
        server.finish();
    }
}
