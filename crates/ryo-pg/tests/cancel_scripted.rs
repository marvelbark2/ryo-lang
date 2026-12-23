//! Cancel requests to a server that follows a script. (`cancel_live` has what
//! becomes of a statement.)

#[path = "conn_scripted/server.rs"]
#[allow(dead_code)]
mod server;
// Its tests run here as well; what is wanted are the certificates.
#[path = "conn_scripted/tls.rs"]
#[allow(dead_code)]
mod tls;

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ryo_pg::api::{Deadline, ErrorKind, Flight, Params, Statement};
use ryo_pg::cancel::Canceller;
use ryo_pg::conn::{Conn, ConnectError, Connector, Settings, Unprepared};

use server::{
    KEY, Peer, Server, accept, authentication_ok, be, error, greeting, ready, serve, serve_all,
};
use tls::Authority;

pub fn soon() -> Deadline {
    within(Duration::from_secs(20))
}

fn within(time: Duration) -> Deadline {
    Deadline::after(Instant::now(), time)
}

pub async fn connect(url: &str) -> Result<Conn, ConnectError> {
    connector(url).connect(soon()).await
}

fn connector(url: &str) -> Connector {
    Connector::new(url.parse::<Settings>().unwrap()).unwrap()
}

/// A flight of one statement without parameters.
pub fn one(sql: &str) -> Flight {
    let mut flight = Flight::new();
    let statement = Arc::new(Statement::new(sql, []).unwrap());
    flight.execute(&statement, &Params::new()).unwrap();
    flight
}

/// Reads a cancel request for the session with [`KEY`] and nothing else.
fn cancel_request<S: Read + Write>(peer: &mut Peer<S>) {
    let expected = [&[4, 210, 22, 46][..], &be(KEY.0), &be(KEY.1)].concat();
    assert_eq!(peer.untyped(), expected);
}

/// Opens a connection to a server, stops its statement and reads its reply.
/// The request must not return before `closed` is set.
async fn cancel(url: &str, tls: bool, closed: &AtomicBool) {
    let connector = connector(url);
    let mut conn = connector.connect(soon()).await.unwrap();
    assert_eq!(conn.is_tls(), tls);
    let canceller = Canceller::of(&connector, &conn).unwrap();
    let mut pending = conn.send(one("SELECT pg_sleep(60)"), &mut Unprepared);
    let reply = conn.reply(&mut pending);
    let request = async {
        canceller.request(soon()).await.unwrap();
        assert!(
            closed.load(Ordering::SeqCst),
            "it did not wait for the end of the stream"
        );
    };
    let (reply, ()) = tokio::join!(reply, request);
    assert_eq!(
        reply.into_result().unwrap_err().kind(),
        ErrorKind::Cancelled
    );
    conn.close().await;
}

/// Answers the statement that was stopped.
fn stopped<S: Read + Write>(session: &mut Peer<S>) {
    let stopped = error(
        b'E',
        "ERROR",
        "57014",
        "canceling statement due to user request",
    );
    session.send(&[server::parsed(), server::bound(), stopped, ready(b'I')].concat());
    session.expect(b'X');
    session.expect_end();
}

/// How long the server takes over a request, so that not to wait shows.
const TAKEN: Duration = Duration::from_millis(100);

#[tokio::test]
async fn a_request_goes_to_the_server_and_waits_until_it_was_passed_on() {
    let closed = Arc::new(AtomicBool::new(false));
    let set = Arc::clone(&closed);
    let server = serve_all(move |listener| {
        let mut session = accept(listener);
        session.log_in();
        session.until_sync();
        let mut request = accept(listener);
        cancel_request(&mut request);
        std::thread::sleep(TAKEN);
        set.store(true, Ordering::SeqCst);
        drop(request);
        stopped(&mut session);
    });
    cancel(&server.url(), false, &closed).await;
    server.finish();
}

/// The secret in the request is worth as much as the connection's encryption.
/// PostgreSQL closes the stream without the goodbye of TLS; one that says it is
/// understood as well.
#[tokio::test]
async fn a_request_goes_over_tls_where_the_connection_does() {
    for goodbye in [false, true] {
        let authority = Authority::new("the test authority");
        let config = authority.server(&["localhost"], |_| {});
        let closed = Arc::new(AtomicBool::new(false));
        let set = Arc::clone(&closed);
        let server = serve_all(move |listener| {
            let mut session = accept(listener).over_tls(Arc::clone(&config));
            session.startup();
            session.send(&greeting());
            session.until_sync();
            let mut request = accept(listener).over_tls(config);
            cancel_request(&mut request);
            std::thread::sleep(TAKEN);
            set.store(true, Ordering::SeqCst);
            if goodbye {
                request.stream.conn.send_close_notify();
                request.stream.flush().unwrap();
            }
            drop(request);
            stopped(&mut session);
        });
        let url = tls::url(&server, "localhost", &authority.file());
        cancel(&url, true, &closed).await;
        server.finish();
    }
}

/// Over the same socket, not to a port of the host.
#[cfg(unix)]
#[tokio::test]
async fn a_request_goes_to_a_unix_socket_where_the_connection_does() {
    let directory = tempfile::tempdir().unwrap();
    let socket = directory.path().join(".s.PGSQL.5432");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let closed = Arc::new(AtomicBool::new(false));
    let set = Arc::clone(&closed);
    let server = std::thread::spawn(move || {
        let accept = || {
            let (stream, _) = listener.accept().unwrap();
            Peer { stream }
        };
        let mut session = accept();
        session.log_in();
        session.until_sync();
        let mut request = accept();
        cancel_request(&mut request);
        std::thread::sleep(TAKEN);
        set.store(true, Ordering::SeqCst);
        drop(request);
        stopped(&mut session);
    });
    let url = format!("postgresql://ada@/app?host={}", directory.path().display());
    cancel(&url, false, &closed).await;
    server.join().unwrap();
}

/// A session that lives, and what became of the request to `script`.
async fn requested(
    deadline: impl FnOnce() -> Deadline,
    parameters: &str,
    script: impl FnOnce(&std::net::TcpListener) + Send + 'static,
) -> (Server, Result<(), ryo_pg::api::DbError>, Duration) {
    let server = serve_all(move |listener| {
        let mut session = accept(listener);
        session.log_in();
        script(listener);
        session.expect_end();
    });
    let connector = connector(&server.url_with(&format!("sslmode=disable{parameters}")));
    let conn = connector.connect(soon()).await.unwrap();
    let canceller = Canceller::of(&connector, &conn).unwrap();
    let begun = Instant::now();
    let outcome = canceller.request(deadline()).await;
    (server, outcome, begun.elapsed())
}

/// The deadline ends the wait, and so does the time that the settings allow for
/// a connection.
#[tokio::test]
async fn a_server_that_never_closes_is_not_waited_for() {
    let time = Duration::from_millis(150);
    for (deadline, parameters, least) in [
        (Some(time), "", time),
        (None, "&connect_timeout=1", Duration::from_secs(1)),
    ] {
        let deadline = || deadline.map_or(Deadline::NONE, within);
        let (server, outcome, took) = requested(deadline, parameters, |listener| {
            let mut request = accept(listener);
            cancel_request(&mut request);
            // The client gives it up.
            request.expect_end();
        })
        .await;
        assert_eq!(outcome.unwrap_err().kind(), ErrorKind::Cancelled);
        assert!(took >= least && took < Duration::from_secs(10), "{took:?}");
        server.finish();
    }
}

#[tokio::test]
async fn nothing_is_sent_after_the_deadline() {
    let passed = || Deadline::at(Instant::now());
    let (server, outcome, _) = requested(passed, "", |listener| {
        listener.set_nonblocking(true).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let accepted = listener.accept();
        assert!(accepted.is_err(), "{accepted:?}");
    })
    .await;
    assert_eq!(outcome.unwrap_err().kind(), ErrorKind::Cancelled);
    server.finish();
}

/// A server that cannot start a process says so instead of closing the
/// connection.
#[tokio::test]
async fn an_answer_is_no_confirmation() {
    let (server, outcome, _) = requested(soon, "", |listener| {
        let mut request = accept(listener);
        cancel_request(&mut request);
        request.send(b"Ecould not fork new process for connection\0");
    })
    .await;
    assert_eq!(outcome.unwrap_err().kind(), ErrorKind::ConnectionLost);
    server.finish();
}

#[tokio::test]
async fn a_server_that_is_gone_is_an_error() {
    let server = serve(|mut peer| {
        peer.log_in();
        peer.expect_end();
    });
    let connector = connector(&server.url());
    let conn = connector.connect(soon()).await.unwrap();
    let canceller = Canceller::of(&connector, &conn).unwrap();
    drop(conn);
    server.finish();
    let error = canceller.request(soon()).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ConnectionLost);
}

/// Without a key there is nothing to ask with.
#[tokio::test]
async fn a_session_without_a_key_has_no_canceller() {
    let server = serve(|mut peer| {
        peer.startup();
        peer.send(&authentication_ok());
        for (name, value) in server::REPORTED {
            peer.send(&server::parameter(name, value));
        }
        peer.send(&ready(b'I'));
        peer.expect_end();
    });
    let connector = connector(&server.url());
    let conn = connector.connect(soon()).await.unwrap();
    assert!(Canceller::of(&connector, &conn).is_none());
    drop(conn);
    server.finish();
}

/// A lease that is dropped leaves the request to a task of its thread, and the
/// canceller may have been made on another one.
#[tokio::test]
async fn a_canceller_outlives_the_connection() {
    fn is_sent<T: Clone + Send + 'static>(value: T) -> T {
        value
    }
    let (closed, wait) = mpsc::channel();
    let server = serve_all(move |listener| {
        let mut session = accept(listener);
        session.log_in();
        session.expect_end();
        cancel_request(&mut accept(listener));
        closed.send(()).unwrap();
    });
    let connector = connector(&server.url());
    let conn = connector.connect(soon()).await.unwrap();
    let canceller = is_sent(Canceller::of(&connector, &conn).unwrap());
    // The secret is not for the log.
    let shown = format!("{canceller:?}");
    assert!(!shown.contains(&KEY.1.to_string()), "{shown}");
    drop(conn);
    let local = tokio::task::LocalSet::new();
    let task = local.spawn_local(async move { canceller.request(soon()).await });
    local.run_until(task).await.unwrap().unwrap();
    wait.recv().unwrap();
    server.finish();
}
