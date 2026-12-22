//! Clients that read steadily and slowly, on real sockets, over both
//! drivers. What they are sent takes many times longer to reach them than
//! any one wait lasts, and they get all of it: as long as a client takes
//! something, it is there. `tests/ws_connection.rs` has the same with the
//! default periods, on a paused clock.

mod ws_support;

use std::rc::Rc;
use std::time::{Duration, Instant};

use ryo_http::ws::{Close, CloseCause, CloseCode, Config, EndCause, OUTBOX_MAX};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::MissedTickBehavior;
use ws_support::net::{
    Duplex, H2Client, Proto, Route, serve_nearby, until, upgrade_h1_over, within,
};
use ws_support::*;

/// What a client takes in a second.
const RATE: usize = 8 * 1024;

/// Opens a socket of `route`, over HTTP/2 with little room for its stream,
/// as the kernel has little for the connection.
async fn open_nearby(proto: Proto, route: &Rc<Route>) -> Box<dyn Duplex> {
    let io = serve_nearby(proto, route);
    match proto {
        Proto::H1 => Box::new(upgrade_h1_over(io).await),
        Proto::H2 => {
            let client = H2Client::with_window(io, 4 * 1024).await;
            Box::new(client.upgrade().await)
        }
    }
}

/// What a client has read.
#[derive(Default)]
struct Read {
    /// The payloads' bytes, and the messages they made.
    bytes: usize,
    messages: usize,
    pings: usize,
    close: Option<Frame>,
}

/// Reads [`RATE`] bytes a second until `enough`, and answers each ping when
/// it has come to it.
async fn read_until(
    io: &mut Box<dyn Duplex>,
    what: &str,
    route: &Route,
    enough: impl Fn(&Read) -> bool,
) -> Read {
    let (mut buffer, mut read) = (Vec::new(), Read::default());
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    while !enough(&read) {
        tick.tick().await;
        let mut part = (&mut *io).take(RATE as u64 / 20);
        let more = within(what, part.read_buf(&mut buffer)).await;
        assert!(
            more.is_ok_and(|n| n > 0),
            "{what}: given up after {} bytes and {} pings: {:?}",
            read.bytes,
            read.pings,
            route.finished.borrow(),
        );
        for f in read_frames(&mut buffer) {
            match f.op {
                PING => {
                    read.pings += 1;
                    io.write_all(&frame(PONG, b"")).await.unwrap();
                }
                CLOSE => read.close = Some(f),
                _ => {
                    read.bytes += f.payload.len();
                    read.messages += usize::from(f.fin);
                }
            }
        }
    }
    read
}

#[test]
fn a_burst_reaches_a_client_that_takes_a_little_at_a_time() {
    // One turn sends more messages than may wait, and closes. Those there
    // was no place for were handed on, the large ones before all others:
    // they take the client longer than the closing may stand still.
    const LARGE: usize = 6;
    const LEN: usize = 8000;
    async fn over(proto: Proto) {
        let mut config = Config::new(1 << 20);
        config.close_within = Duration::from_millis(2500);
        let route = Route::new(config, |socket| async move {
            socket.message().await.unwrap();
            for _ in 0..LARGE {
                socket.send(binary(vec![5; LEN])).unwrap();
            }
            for _ in 0..OUTBOX_MAX {
                socket.send(text("small")).unwrap();
            }
            socket.close(Close::new(CloseCause::Finished(CloseCode::NORMAL)));
        });
        let mut c = open_nearby(proto, &route).await;
        c.write_all(&frame(TEXT, b"go")).await.unwrap();
        let started = Instant::now();
        let what = format!("{proto:?}, the burst");
        let read = read_until(&mut c, &what, &route, |r| r.close.is_some()).await;
        assert_eq!(read.messages, LARGE + OUTBOX_MAX, "{what}");
        assert_eq!(read.bytes, LARGE * LEN + 5 * OUTBOX_MAX, "{what}");
        assert_eq!(read.close, Some(Frame::close(1000, "")), "{what}");
        assert!(started.elapsed() > secs(5), "{what}: this client is fast");
        c.write_all(&close_frame(1000, "")).await.unwrap();
        c.shutdown().await.unwrap();
        assert!(route.ended(1).await.clean, "{what}");
    }
    run(async {
        tokio::join!(over(Proto::H1), over(Proto::H2));
    });
}

#[test]
fn a_large_message_reaches_a_client_that_takes_a_little_at_a_time() {
    // It is sent pings meanwhile, and one that is due waits for what is on
    // its way before it: the time for an answer passes while less than a
    // fragment of the message is taken.
    const LEN: usize = 64 * 1024;
    async fn over(proto: Proto) {
        let mut config = Config::new(1 << 20);
        config.ping_after = Duration::from_millis(500);
        config.pong_within = Duration::from_millis(1500);
        let route = Route::new(config, |socket| async move {
            socket.send(binary(vec![5; LEN])).unwrap();
            while socket.message().await.is_some() {}
        });
        let mut c = open_nearby(proto, &route).await;
        let what = format!("{proto:?}, the message");
        let read = read_until(&mut c, &what, &route, |r| r.messages == 1).await;
        assert_eq!(read.bytes, LEN, "{what}");
        assert!(read.pings > 0, "{what}");
        // Once it reads nothing more, it is given up like any other.
        until("the end", || !route.finished.borrow().is_empty()).await;
        let end = route.finished.borrow()[0].end.clone();
        assert_eq!(end.cause(), EndCause::Unanswered, "{what}");
    }
    run(async {
        tokio::join!(over(Proto::H1), over(Proto::H2));
    });
}
