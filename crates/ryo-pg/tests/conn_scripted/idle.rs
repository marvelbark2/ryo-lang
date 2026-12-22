//! What a session says while nothing is asked of it, and a flight that is
//! sent before the client has read that. It is no answer to the flight, and
//! the flight is not sent.
//!
//! The runtime notices what has come when it has a turn, so what comes while
//! its thread is busy can only be learned from the socket itself. Only on Unix
//! can it be asked.

use std::io::{Read, Write};
use std::sync::mpsc::{Receiver, RecvError, Sender, channel};
use std::time::Duration;

use ryo_pg::api::ErrorKind;
use ryo_pg::conn::{Conn, Unprepared};

use super::server::{Peer, error, message, ready, select, serve, serve_socket};
use super::tls::{Authority, url};
use super::{connect, one, open};

/// An error that does not end the session, and one that does.
fn words() -> [Vec<u8>; 2] {
    let idle = error(b'E', "ERROR", "58P01", "reported while idle");
    let ended = error(b'E', "FATAL", "57P05", "idle for too long");
    [[idle, ready(b'I')].concat(), ended]
}

/// Answers one flight, and then says what it is told to say.
fn speak<S: Read + Write>(mut peer: Peer<S>, told: &Receiver<Vec<u8>>) {
    peer.log_in();
    peer.until_sync();
    peer.send(&[select(&[1]), ready(b'I')].concat());
    peer.send(&told.recv().unwrap());
    // Keeps the connection open until the client has seen enough.
    assert_eq!(told.recv(), Err(RecvError));
}

/// Has the server say `said` while the client's thread is busy, and then
/// sends a flight.
async fn nothing_is_written_after(mut conn: Conn, tell: Sender<Vec<u8>>, said: Vec<u8>) {
    assert!(conn.run(&one("ONE")).await.is_ok());
    tell.send(said).unwrap();
    // Not `tokio::time::sleep`: the runtime is to have no turn.
    std::thread::sleep(Duration::from_millis(50));
    let before = conn.traffic().bytes_out;
    let reply = conn.run(&one("UPDATE")).await;
    let failure = reply.failure().expect("the answer to nothing");
    assert_eq!(conn.traffic().bytes_out, before, "nothing was written");
    assert_eq!((failure.step(), failure.is_in_doubt()), (0, false));
    assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{failure:?}");
    assert!(conn.is_broken());
}

#[tokio::test]
async fn it_is_read_from_a_tcp_socket_before_a_flight_is_written() {
    for said in words() {
        let (tell, told) = channel();
        let server = serve(move |peer| speak(peer, &told));
        nothing_is_written_after(open(&server).await, tell, said).await;
        server.finish();
    }
}

#[tokio::test]
async fn it_is_read_from_a_unix_socket_before_a_flight_is_written() {
    // The last time behind so much that the socket must be asked how much,
    // where it holds that: on macOS it holds 8 KiB, and what the server still
    // waits to write nobody can see.
    let count = if cfg!(target_os = "linux") {
        5_000
    } else {
        300
    };
    let much = message(b'A', b"\0\0\0\x01orders\x0017\0").repeat(count);
    let [idle, ended] = words();
    for said in [idle.clone(), ended, [much, idle].concat()] {
        let (tell, told) = channel();
        let directory = tempfile::tempdir().unwrap();
        let server = serve_socket(directory.path(), move |peer| speak(peer, &told));
        let url = format!("postgresql://ada@/app?host={}", directory.path().display());
        let conn = connect(&url).await.unwrap();
        nothing_is_written_after(conn, tell, said).await;
        server.finish();
    }
}

#[tokio::test]
async fn it_is_read_from_tls_before_a_flight_is_written() {
    let authority = Authority::new("the test authority");
    for said in words() {
        let config = authority.server(&["localhost"], |_| {});
        let (tell, told) = channel();
        let server = serve(move |peer| speak(peer.over_tls(config), &told));
        let url = url(&server, "localhost", &authority.file());
        let conn = connect(&url).await.unwrap();
        nothing_is_written_after(conn, tell, said).await;
        server.finish();
    }
}

/// A TLS record comes in two parts, and a flight is sent between them. The
/// first part says nothing that the client can read, but that something is on
/// its way.
#[tokio::test]
async fn a_flight_waits_for_the_rest_of_a_record() {
    let authority = Authority::new("the test authority");
    let [idle, _] = words();
    for cut in [1, 3, 5, 6, 40] {
        let config = authority.server(&["localhost"], |_| {});
        let (tell, told) = channel::<()>();
        let said = idle.clone();
        let server = serve(move |peer| {
            let mut peer = peer.over_tls(config);
            peer.log_in();
            peer.until_sync();
            peer.send(&[select(&[1]), ready(b'I')].concat());
            let mut record = Vec::new();
            peer.stream.conn.writer().write_all(&said).unwrap();
            peer.stream.conn.write_tls(&mut record).unwrap();
            let (begin, end) = record.split_at(cut);
            told.recv().unwrap();
            peer.stream.sock.write_all(begin).unwrap();
            told.recv().unwrap();
            peer.stream.sock.write_all(end).unwrap();
            assert_eq!(told.recv(), Err(RecvError));
        });
        let url = url(&server, "localhost", &authority.file());
        let mut conn = connect(&url).await.unwrap();
        assert!(conn.run(&one("ONE")).await.is_ok());
        tell.send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        let before = conn.traffic();
        let flight = one("UPDATE");
        let mut pending = conn.send(&flight, &mut Unprepared);
        let wait = Duration::from_millis(30);
        let waited = tokio::time::timeout(wait, conn.reply(&mut pending)).await;
        assert!(waited.is_err(), "cut at {cut}: {waited:?}");
        assert_eq!(conn.traffic().bytes_in, before.bytes_in + cut as u64);
        tell.send(()).unwrap();
        let reply = conn.reply(&mut pending).await;
        let failure = reply.failure().expect("the answer to nothing");
        assert_eq!(conn.traffic().bytes_out, before.bytes_out, "cut at {cut}");
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{failure:?}");
        assert!(!failure.is_in_doubt() && conn.is_broken(), "cut at {cut}");
        drop(tell);
        server.finish();
    }
}
