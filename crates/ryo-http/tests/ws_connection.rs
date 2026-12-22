//! A WebSocket connection over a transport made of memory, under a paused
//! clock: who polls what, pings and their answer, the two queues, the
//! closing handshake and the ending the handler is told (§16.4(12), §16.5).

mod ws_support;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use ryo_http::ws::{
    Close, CloseCause, CloseCode, CloseError, Config, EndCause, Finished, MESSAGE_COST, Message,
    OUTBOX_MAX, SendError, Socket, UNREAD_MAX,
};
use tokio::time::{Instant, advance, sleep};
use ws_support::*;

const LIMIT: usize = 1 << 20;

fn config() -> Config {
    Config::new(LIMIT)
}

fn normal() -> Close {
    Close::new(CloseCause::Finished(CloseCode::NORMAL))
}

/// The cause, code and reason the handler is given.
fn ending(socket: &Socket) -> (EndCause, u16, String) {
    let end = socket.end().expect("the connection has ended");
    (end.cause(), end.code(), end.reason().to_owned())
}

fn over(cause: EndCause, code: u16) -> (EndCause, u16, String) {
    (cause, code, String::new())
}

/// The messages that can be taken now, and whether the end was reached.
fn take(socket: &Socket) -> (Vec<Message>, bool) {
    let mut cx = Context::from_waker(std::task::Waker::noop());
    let mut messages = Vec::new();
    loop {
        match socket.poll_message(&mut cx) {
            Poll::Ready(Some(m)) => messages.push(m),
            Poll::Ready(None) => return (messages, true),
            Poll::Pending => return (messages, false),
        }
    }
}

/// Drops the socket of a connection that has nothing left to do but wait for
/// that, and gives how the connection finished. The transport, and with it
/// the exchange, lasts until then and no longer.
async fn let_go(
    client: &Client,
    socket: Socket,
    connection: tokio::task::JoinHandle<Finished>,
) -> Finished {
    settle().await;
    assert!(!connection.is_finished(), "it left the turn behind");
    assert!(!client.dropped(), "the exchange ended before the turn");
    drop(socket);
    settle().await;
    assert!(connection.is_finished(), "something else keeps it");
    assert!(client.dropped());
    connection.await.unwrap()
}

// ---------------------------------------------------------------------------
// Messages, and a connection that runs by itself

#[test]
fn messages_go_both_ways_whole_and_in_order() {
    paused(async {
        let (client, socket, _connection) = start(config());
        client.send([frame(TEXT, b"one"), unfinished(BIN, b"t")].concat());
        client.send(frame(CONT, b"wo"));
        assert_eq!(socket.message().await, Some(text("one")));
        assert_eq!(socket.message().await, Some(binary("two")));
        socket.send(text("three")).unwrap();
        socket.send(binary("four")).unwrap();
        settle().await;
        assert_eq!(
            client.frames(),
            [Frame::text("three"), Frame::new(BIN, "four")]
        );
        assert_eq!(socket.end(), None);
    });
}

#[test]
fn the_connection_lives_while_the_handler_waits_on_something_else() {
    // The handler takes one message and then waits for more than ten minutes
    // without a look at its socket, in the same task as the connection.
    paused(async {
        let (client, socket, connection) = open(config());
        let started = Instant::now();
        let left = Rc::new(Cell::new(None));
        let handler = {
            let left = left.clone();
            async move {
                assert_eq!(socket.message().await, Some(text("work")));
                socket.send(text("working")).unwrap();
                let events = socket.events();
                tokio::select! {
                    () = sleep(secs(605)) => {}
                    () = events.closed() => panic!("the client is there"),
                }
                socket.send(text("done")).unwrap();
                events.closed().await;
                left.set(Some(started.elapsed()));
                socket.end().unwrap()
            }
        };
        let peer = async {
            client.send(frame(TEXT, b"work"));
            let mut answered = 0;
            // A ping of the client's every ten seconds, for ten minutes.
            for i in 0..60u8 {
                sleep(secs(10)).await;
                client.send(frame(PING, &[i]));
                settle().await;
                for f in client.frames() {
                    if f.op == PONG {
                        assert_eq!(f.payload, [answered]);
                        answered += 1;
                    } else {
                        assert_eq!((i, f), (0, Frame::text("working")));
                    }
                }
                assert_eq!(answered, i + 1, "answered at once");
            }
            sleep(secs(6)).await;
            assert_eq!(client.frames(), [Frame::text("done")]);
            // And its departure is seen though nobody reads or writes.
            sleep(secs(4)).await;
            client.end();
        };
        let (end, finished, ()) = tokio::join!(handler, connection, peer);
        assert_eq!(left.get(), Some(secs(610)));
        assert_eq!(finished.end, end);
        assert_eq!((end.cause(), end.code()), (EndCause::Lost, 1006));
    });
}

#[test]
fn a_long_message_goes_out_in_fragments_with_pongs_between_them() {
    paused(async {
        let (client, socket, _connection) = start(config());
        client.read(false);
        let long: Vec<u8> = (0..100_000u32).map(|i| i as u8).collect();
        socket.send(binary(long.clone())).unwrap();
        socket.send(text("after")).unwrap();
        settle().await;
        client.send(frame(PING, b"now?"));
        settle().await;
        client.read(true);
        settle().await;
        let frames = client.frames();
        let pong = frames.iter().position(|f| f.op == PONG).unwrap();
        assert!((1..3).contains(&pong), "the pong is frame {pong}");
        assert_eq!(frames[pong], Frame::new(PONG, "now?"));
        let data: Vec<&Frame> = frames.iter().filter(|f| f.op != PONG).collect();
        assert_eq!((data[0].op, data[0].fin), (BIN, false));
        let last = data.len() - 2;
        for (i, f) in data[1..=last].iter().enumerate() {
            assert_eq!((f.op, f.fin), (CONT, i + 1 == last));
        }
        let joined: Vec<u8> = data[..=last]
            .iter()
            .flat_map(|f| f.payload.clone())
            .collect();
        assert_eq!(joined, long);
        assert_eq!(*data[last + 1], Frame::text("after"));
    });
}

#[test]
fn a_pong_does_not_wait_behind_everything_queued() {
    paused(async {
        let (client, socket, _connection) = start(config());
        client.read(false);
        for _ in 0..100 {
            socket.send(binary([1; 5_000])).unwrap();
        }
        settle().await;
        client.send(frame(PING, b"p"));
        settle().await;
        client.read(true);
        settle().await;
        // Three of them went out as one chunk, and then the pong.
        let frames = client.frames();
        assert_eq!(frames.len(), 101);
        let pong = frames.iter().position(|f| f.op == PONG);
        assert_eq!(pong, Some(3));
    });
}

#[test]
fn pings_nobody_takes_the_answers_of_are_answered_by_the_last() {
    paused(async {
        let (client, _socket, _connection) = start(config());
        client.read(false);
        client.send(frame(PING, b"first"));
        settle().await;
        for i in 0..20_000u32 {
            client.send(frame(PING, &i.to_be_bytes()));
        }
        settle().await;
        assert_eq!(client.unread(), 0, "a flood does not stop the reading");
        client.read(true);
        settle().await;
        let frames = client.frames();
        let bytes: usize = frames.iter().map(|f| 2 + f.payload.len()).sum();
        assert!(bytes <= 5 * 1024, "{bytes} bytes of pongs were held");
        assert_eq!(frames[0], Frame::new(PONG, "first"));
        assert_eq!(
            frames.last(),
            Some(&Frame::new(PONG, 19_999u32.to_be_bytes()))
        );
        // Those that are held keep their order.
        assert!(frames[1..].is_sorted_by_key(|f| f.payload.clone()));
    });
}

// ---------------------------------------------------------------------------
// Pings (§16.4(12))

#[test]
fn a_ping_goes_out_after_thirty_seconds_without_traffic_and_not_before() {
    paused(async {
        let (client, socket, _connection) = start(config());
        sleep(Duration::from_millis(29_990)).await;
        assert_eq!(client.frames(), []);
        sleep(Duration::from_millis(20)).await;
        assert_eq!(client.frames(), [Frame::new(PING, "")]);
        // The answer is traffic: the next one is thirty seconds after it.
        sleep(secs(10)).await;
        client.send(frame(PONG, b""));
        sleep(Duration::from_millis(29_990)).await;
        assert_eq!(client.frames(), []);
        sleep(Duration::from_millis(20)).await;
        assert_eq!(client.frames(), [Frame::new(PING, "")]);
        assert_eq!(socket.end(), None);
    });
}

#[test]
fn any_bytes_from_the_client_are_traffic_and_what_is_sent_is_not() {
    paused(async {
        // A frame that takes minutes to arrive, a byte at a time.
        let (client, _socket, _connection) = start(config());
        for byte in frame(TEXT, b"slow") {
            sleep(secs(25)).await;
            client.send([byte]);
        }
        settle().await;
        assert_eq!(client.frames(), []);
        // Messages to the client every ten seconds, and silence from it.
        let (client, socket, _connection) = start(config());
        for _ in 0..3 {
            sleep(secs(10)).await;
            socket.send(text("news")).unwrap();
        }
        settle().await;
        let ops: Vec<u8> = client.frames().iter().map(|f| f.op).collect();
        assert_eq!(ops.iter().filter(|op| **op == PING).count(), 1, "{ops:?}");
    });
}

#[test]
fn an_unanswered_ping_ends_the_connection_after_thirty_more() {
    paused(async {
        let started = Instant::now();
        let (client, socket, connection) = start(config());
        let events = socket.events();
        events.closed().await;
        let waited = started.elapsed();
        assert!(
            waited >= secs(60) && waited < secs(61),
            "it took {waited:?}"
        );
        assert_eq!(ending(&socket), over(EndCause::Unanswered, 1006));
        assert_eq!(socket.message().await, None);
        assert_eq!(socket.send(text("x")), Err(SendError::Closed));
        let finished = let_go(&client, socket, connection).await;
        assert_eq!(finished.end.cause(), EndCause::Unanswered);
        assert!(!finished.clean);
        // No Close, no end of stream: the transport was let go of.
        assert_eq!(client.frames(), [Frame::new(PING, "")]);
        assert!(!client.finished());
    });
}

#[test]
fn what_the_server_goes_on_sending_does_not_put_the_end_off() {
    paused(async {
        // A topic that speaks every second, to a client whose kernel takes
        // it all and which is not there any more.
        let started = Instant::now();
        let (client, socket, _connection) = start(config());
        while socket.send(text("news")).is_ok() {
            assert!(started.elapsed() < secs(100), "it is still open");
            sleep(secs(1)).await;
        }
        let waited = started.elapsed();
        assert!(
            waited >= secs(60) && waited < secs(62),
            "it took {waited:?}"
        );
        assert_eq!(ending(&socket), over(EndCause::Unanswered, 1006));
        let pings = client.frames().iter().filter(|f| f.op == PING).count();
        assert_eq!(pings, 1);
    });
}

#[test]
fn any_bytes_are_an_answer_and_a_late_one_counts() {
    paused(async {
        let (client, socket, _connection) = start(config());
        // Never a pong: the first byte of a message, 29 seconds late.
        for _ in 0..5 {
            sleep(secs(59)).await;
            assert_eq!(client.frames(), [Frame::new(PING, "")]);
            client.send(frame(PONG, b"unsolicited, and all the same"));
            settle().await;
        }
        assert_eq!(socket.end(), None);
    });
}

#[test]
fn a_ping_the_client_does_not_take_is_not_answered_either() {
    paused(async {
        let started = Instant::now();
        let (client, socket, _connection) = start(config());
        client.read(false);
        socket.send(text("nobody reads this")).unwrap();
        socket.events().closed().await;
        let waited = started.elapsed();
        assert!(
            waited >= secs(60) && waited < secs(61),
            "it took {waited:?}"
        );
        assert_eq!(ending(&socket), over(EndCause::Unanswered, 1006));
    });
}

#[test]
fn the_time_to_answer_starts_when_the_ping_has_gone_out() {
    paused(async {
        let (client, socket, _connection) = start(config());
        client.read(false);
        socket.send(text("in the way")).unwrap();
        // Due at 30 seconds, taken by the client at 50.
        sleep(secs(50)).await;
        client.read(true);
        settle().await;
        assert_eq!(
            client.frames(),
            [Frame::text("in the way"), Frame::new(PING, "")]
        );
        sleep(secs(29)).await;
        assert_eq!(socket.end(), None);
        sleep(secs(2)).await;
        assert_eq!(ending(&socket), over(EndCause::Unanswered, 1006));
    });
}

#[test]
fn a_thread_that_was_busy_does_not_find_its_clients_silent() {
    paused(async {
        let (client, socket, _connection) = start(config());
        sleep(secs(31)).await;
        assert_eq!(client.frames(), [Frame::new(PING, "")]);
        // The thread stands still for two minutes, in which the pong comes.
        client.send(frame(PONG, b""));
        advance(secs(120)).await;
        settle().await;
        assert_eq!(socket.end(), None);
        sleep(secs(20)).await;
        assert_eq!(socket.end(), None);
    });
}

#[test]
fn an_answer_that_another_task_has_yet_to_bring_in_still_counts() {
    // As over HTTP/2, where the driver's task reads for the connection's: it
    // was woken for the pong, and its turn comes after the timer's.
    paused(async {
        let (client, socket, _connection) = start(config());
        sleep(secs(31)).await;
        let client = Rc::new(client);
        let answered = Rc::new(tokio::sync::Notify::new());
        tokio::task::spawn_local({
            let (client, answered) = (client.clone(), answered.clone());
            async move {
                answered.notified().await;
                client.send(frame(PONG, b""));
            }
        });
        settle().await;
        // The thread stands still past the end of the client's time. The
        // timers are looked at first, then the driver is woken.
        advance(secs(120)).await;
        answered.notify_one();
        settle().await;
        assert_eq!(socket.end(), None);
    });
}

#[test]
fn the_periods_are_the_configurations() {
    paused(async {
        let mut config = config();
        config.ping_after = secs(3);
        config.pong_within = secs(4);
        let started = Instant::now();
        let (_client, socket, _connection) = start(config);
        socket.events().closed().await;
        let waited = started.elapsed();
        assert!(waited >= secs(7) && waited < secs(8), "it took {waited:?}");
        // A period past the clock's end is one that never ends.
        config.ping_after = Duration::MAX;
        let (client, socket, _connection) = start(config);
        sleep(secs(3600)).await;
        assert_eq!((client.frames(), socket.end()), (vec![], None));
    });
}

#[test]
fn a_last_look_is_taken_each_time_the_client_has_time_anew() {
    paused(async {
        let (client, socket, connection) = open(config());
        let mut connection = std::pin::pin!(connection);
        let mut cx = Context::from_waker(std::task::Waker::noop());
        let mut poll = || assert!(connection.as_mut().poll(&mut cx).is_pending());
        client.read(false);
        socket.send(text("in the way")).unwrap();
        poll();
        // The ping is due, and is not taken in time. In the turn before the
        // last look the client takes it: its time begins again.
        advance(secs(31)).await;
        poll();
        advance(secs(31)).await;
        poll();
        client.read(true);
        poll();
        assert_eq!(
            client.frames(),
            [Frame::text("in the way"), Frame::new(PING, "")]
        );
        // When that is up too, its answer is brought in a turn too late for
        // the first look.
        advance(secs(31)).await;
        poll();
        assert_eq!(socket.end(), None);
        client.send(frame(PONG, b""));
        poll();
        assert_eq!((client.unread(), socket.end()), (0, None));
    });
}

#[test]
fn a_period_of_nothing_is_the_shortest_there_is() {
    // Whether the client is read from or not, the thread goes on.
    paused(async {
        for unread in [0, 70] {
            let mut config = config();
            config.ping_after = Duration::ZERO;
            let (client, socket, _connection) = start(config);
            for _ in 0..unread {
                client.send(frame(BIN, &[1; 1000]));
            }
            sleep(Duration::from_millis(100)).await;
            assert_eq!(socket.end(), None);
            let pings = client.frames().len();
            assert!((1..=100).contains(&pings), "{pings} pings");
        }
    });
}

// ---------------------------------------------------------------------------
// Unread messages

#[test]
fn a_slow_handler_stops_the_reading_and_the_client_is_not_blamed() {
    paused(async {
        let (client, socket, _connection) = start(config());
        // A client that sends 1 MiB and answers every ping, at the end of it.
        let chunk = frame(BIN, &[7; 1000]);
        for _ in 0..1000 {
            client.send(chunk.clone());
        }
        client.send(frame(PONG, b""));
        settle().await;
        // As many as it takes to reach the bound, and no more.
        let read = 1000 - client.unread() / chunk.len();
        assert_eq!(read, UNREAD_MAX.div_ceil(1000 + MESSAGE_COST));
        // Ten minutes of nothing: the client may well have answered, behind
        // the rest. It is pinged all the same, for the sake of the write.
        sleep(secs(605)).await;
        assert_eq!(socket.end(), None);
        assert_eq!(client.frames(), vec![Frame::new(PING, ""); 20]);
        // Every message is there, in order, as the handler takes them.
        for _ in 0..1000 {
            assert_eq!(socket.message().await, Some(binary([7; 1000])));
        }
        settle().await;
        assert_eq!(client.unread(), 0);
        // From here on silence counts again.
        let resumed = Instant::now();
        socket.events().closed().await;
        let waited = resumed.elapsed();
        assert!(
            waited >= secs(60) && waited < secs(61),
            "it took {waited:?}"
        );
        assert_eq!(ending(&socket), over(EndCause::Unanswered, 1006));
    });
}

#[test]
fn a_silent_client_does_not_outstay_a_slow_handler() {
    paused(async {
        let (client, socket, _connection) = start(config());
        // Enough to stop the reading, and nothing after it.
        for _ in 0..62 {
            client.send(frame(BIN, &[1; 1000]));
        }
        settle().await;
        // The handler takes one, not enough to start it again, and answers:
        // the connection is polled between the two bounds.
        socket.message().await.unwrap();
        socket.send(text("answer")).unwrap();
        settle().await;
        assert_eq!(client.frames(), [Frame::text("answer")]);
        for _ in 0..61 {
            socket.message().await.unwrap();
        }
        let caught_up = Instant::now();
        assert_eq!(socket.message().await, None);
        let waited = caught_up.elapsed();
        assert!(
            waited >= secs(60) && waited < secs(61),
            "it took {waited:?}"
        );
        assert_eq!(client.frames(), [Frame::new(PING, "")]);
        assert_eq!(ending(&socket), over(EndCause::Unanswered, 1006));
    });
}

#[test]
fn a_client_has_the_whole_of_its_time_once_it_is_read_from_again() {
    paused(async {
        // The reading stops at once and starts again after `stopped` seconds;
        // the pings that go out meanwhile, and when the next does.
        for (stopped, meanwhile) in [(20, 0), (55, 1)] {
            let (client, socket, _connection) = start(config());
            for _ in 0..62 {
                client.send(frame(BIN, &[1; 1000]));
            }
            sleep(secs(stopped)).await;
            let pings = vec![Frame::new(PING, ""); meanwhile];
            assert_eq!(client.frames(), pings, "{stopped}");
            assert_eq!(take(&socket).0.len(), 62);
            // Neither the ping that was due before nor the end of an answer's
            // time that began before.
            sleep(secs(29)).await;
            assert_eq!(client.frames(), [], "{stopped}");
            assert_eq!(socket.end(), None, "{stopped}");
            sleep(secs(2)).await;
            if meanwhile == 0 {
                assert_eq!(client.frames(), [Frame::new(PING, "")]);
            } else {
                assert_eq!(ending(&socket), over(EndCause::Unanswered, 1006));
            }
        }
    });
}

#[test]
fn the_pings_of_a_stall_keep_their_own_period() {
    // Whether an answer has less time than that or more.
    paused(async {
        for pong_within in [secs(3), secs(50)] {
            let mut config = config();
            config.ping_after = secs(10);
            config.pong_within = pong_within;
            let (client, socket, _connection) = start(config);
            for _ in 0..70 {
                client.send(frame(BIN, &[1; 1000]));
            }
            sleep(secs(125)).await;
            assert_eq!(client.frames(), vec![Frame::new(PING, ""); 12]);
            assert_eq!(socket.end(), None);
        }
    });
}

#[test]
fn the_pings_of_a_stall_do_not_pile_up_before_a_client_that_reads_nothing() {
    paused(async {
        let (client, socket, _connection) = start(config());
        client.read(false);
        for _ in 0..70 {
            client.send(frame(BIN, &[1; 1000]));
        }
        // Neither side reads: that may last.
        sleep(secs(3600)).await;
        assert_eq!(socket.end(), None);
        client.read(true);
        settle().await;
        assert_eq!(client.frames(), [Frame::new(PING, "")]);
    });
}

#[test]
fn a_close_does_not_wait_for_a_handler_that_takes_nothing() {
    // The client's answer lies behind the messages that stopped the reading.
    paused(async {
        for shutdown in [false, true] {
            let started = Instant::now();
            let (client, socket, connection) = start(config());
            for _ in 0..100 {
                client.send(frame(BIN, &[1; 1000]));
            }
            settle().await;
            assert!(client.unread() > 0);
            if shutdown {
                let deadline = std::time::Instant::now() + secs(30);
                client.signals.shutdown(deadline);
            } else {
                socket.close(normal());
            }
            settle().await;
            let code = if shutdown { 1001 } else { 1000 };
            assert_eq!(client.frames(), [Frame::close(code, "")]);
            client.send(close_frame(code, ""));
            client.end();
            settle().await;
            assert!(client.finished(), "it has said all, and read its answer");
            assert!(let_go(&client, socket, connection).await.clean);
            assert!(started.elapsed() < secs(1));
        }
    });
}

#[test]
fn a_client_that_left_behind_unread_messages_is_found_out_by_a_ping() {
    paused(async {
        let (client, socket, _connection) = start(config());
        for _ in 0..100 {
            client.send(frame(BIN, &[1; 1000]));
        }
        settle().await;
        assert!(client.unread() > 0);
        // The end of its stream lies where nobody reads, and no event of the
        // driver's tells of it.
        client.fail();
        let left = Instant::now();
        socket.events().closed().await;
        let waited = left.elapsed();
        assert!(waited < secs(31), "it took {waited:?}");
        // How it ended is known when the handler has made room to read on.
        assert_eq!(socket.end(), None);
        for _ in 0..100 {
            assert_eq!(socket.message().await, Some(binary([1; 1000])));
        }
        assert_eq!(socket.message().await, None);
        assert_eq!(ending(&socket), over(EndCause::Lost, 1006));
    });
}

#[test]
fn a_ping_that_was_out_when_the_reading_stopped_is_timed_anew() {
    paused(async {
        let (client, socket, _connection) = start(config());
        sleep(secs(31)).await;
        assert_eq!(client.frames(), [Frame::new(PING, "")]);
        // Messages sent before the client saw the ping fill the queue; its
        // pong is behind them.
        for _ in 0..70 {
            client.send(frame(BIN, &[1; 1000]));
        }
        sleep(secs(300)).await;
        assert_eq!(socket.end(), None);
        let (taken, ended) = take(&socket);
        assert!(!ended && taken.len() > 60);
        sleep(secs(20)).await;
        client.send(frame(PONG, b""));
        sleep(secs(25)).await;
        assert_eq!(socket.end(), None);
    });
}

#[test]
fn empty_messages_are_bounded_too() {
    paused(async {
        let (client, socket, _connection) = start(config());
        client.send(frame(BIN, b"").repeat(10_000));
        settle().await;
        let (taken, _) = take(&socket);
        assert_eq!(taken.len(), UNREAD_MAX / MESSAGE_COST);
        settle().await;
        let mut n = taken.len();
        while n < 10_000 {
            n += take(&socket).0.len();
            settle().await;
        }
        assert_eq!(n, 10_000);
    });
}

#[test]
fn one_message_over_the_bound_is_read_whole() {
    paused(async {
        let (client, socket, _connection) = start(config());
        let large = vec![9; UNREAD_MAX * 4];
        client.send(frame(BIN, &large));
        client.send(frame(TEXT, b"next"));
        settle().await;
        assert_eq!(
            client.unread(),
            frame(TEXT, b"next").len(),
            "it stopped behind it"
        );
        assert_eq!(socket.message().await, Some(binary(large)));
        assert_eq!(socket.message().await, Some(text("next")));
    });
}

// ---------------------------------------------------------------------------
// The outgoing queue (§16.5(3))

#[test]
fn two_hundred_and_fifty_six_messages_wait_and_one_more_closes() {
    paused(async {
        let (client, socket, connection) = start(config());
        client.read(false);
        // Fills the transport: these are the driver's, and do not wait here.
        socket.send(binary(vec![0; 10 * SEND_BUFFER])).unwrap();
        settle().await;
        client.send(frame(TEXT, b"unread"));
        settle().await;
        for i in 0..OUTBOX_MAX {
            assert_eq!(socket.send(text(&i.to_string())), Ok(()), "{i}");
        }
        assert_eq!(socket.end(), None);
        let events = socket.events();
        assert!(!events.is_closed());
        assert_eq!(socket.send(text("one too many")), Err(SendError::Overflow));
        assert_eq!(
            ending(&socket),
            over(EndCause::Server(CloseCause::Overflow), 1013)
        );
        assert!(events.is_closed(), "whatever the handler does is over");
        assert_eq!(socket.message().await, None);
        assert_eq!(socket.send(text("later")), Err(SendError::Closed));
        // The client reads again: what waited is gone, the Close comes.
        settle().await;
        client.read(true);
        settle().await;
        let frames = client.frames();
        assert_eq!(frames.last(), Some(&Frame::close(1013, "")));
        assert!(frames[..frames.len() - 1].iter().all(|f| f.op != TEXT));
        client.send(close_frame(1013, ""));
        settle().await;
        client.end();
        assert!(let_go(&client, socket, connection).await.clean);
    });
}

#[test]
fn a_burst_of_any_length_passes_to_a_client_that_reads() {
    paused(async {
        // From one turn, without a chance for the connection to run between:
        // before its first poll, and after.
        let (client, socket, _connection) = start(config());
        for round in 0..2 {
            for i in 0..5000 {
                assert_eq!(socket.send(text(&i.to_string())), Ok(()), "{i}");
            }
            settle().await;
            let frames = client.frames();
            assert_eq!(frames.len(), 5000, "round {round}");
            for (i, f) in frames.iter().enumerate() {
                assert_eq!(*f, Frame::text(&i.to_string()));
            }
        }
        assert_eq!(socket.end(), None);
    });
}

#[test]
fn a_burst_passes_though_the_task_has_used_its_budget_up() {
    paused(async {
        // tokio makes a transport look full to a task that has done much.
        let (client, socket, _connection) = start(config());
        settle().await;
        std::future::poll_fn(|cx| {
            use_budget_up(cx);
            // More than the transport holds before it must write.
            let message = binary([1; 1000]);
            for i in 0..1000 {
                assert_eq!(socket.send(message.clone()), Ok(()), "{i}");
            }
            Poll::Ready(())
        })
        .await;
        settle().await;
        assert_eq!(client.frames().len(), 1000);
    });
}

/// As a handler does that is polled in the connection's task, before it.
fn use_budget_up(cx: &mut Context<'_>) {
    while let Poll::Ready(budget) = tokio::task::coop::poll_proceed(cx) {
        budget.made_progress();
    }
}

#[test]
fn a_connection_reads_and_writes_though_the_task_has_used_its_budget_up() {
    paused(async {
        let (client, socket, connection) = open(config());
        let mut connection = std::pin::pin!(connection);
        client.send(frame(PING, b"there?"));
        socket.send(text("news")).unwrap();
        std::future::poll_fn(|cx| {
            use_budget_up(cx);
            assert!(connection.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        assert_eq!(
            client.frames(),
            [Frame::new(PONG, "there?"), Frame::text("news")]
        );
    });
}

#[test]
fn sending_on_a_failed_transport_is_no_overflow() {
    paused(async {
        let (client, socket, connection) = start(config());
        settle().await;
        client.fail();
        let mut result = Ok(());
        for _ in 0..=OUTBOX_MAX {
            result = socket.send(text("x"));
        }
        assert_eq!(result, Err(SendError::Closed));
        settle().await;
        assert_eq!(ending(&socket), over(EndCause::Lost, 1006));
        let finished = let_go(&client, socket, connection).await;
        assert_eq!(finished.end.cause(), EndCause::Lost);
    });
}

// ---------------------------------------------------------------------------
// Closing

#[test]
fn a_close_goes_out_behind_the_messages_before_it() {
    paused(async {
        let (client, socket, connection) = start(config());
        client.read(false);
        for i in 0..200 {
            socket.send(text(&i.to_string())).unwrap();
        }
        socket.close(Close::requested(4001, "goodbye").unwrap());
        // The handler is done with it from here on.
        assert_eq!(
            ending(&socket),
            (
                EndCause::Server(CloseCause::Finished(CloseCode::new(4001).unwrap())),
                4001,
                "goodbye".to_owned()
            )
        );
        assert_eq!(socket.message().await, None);
        assert_eq!(socket.send(text("late")), Err(SendError::Closed));
        // The first cause stands.
        socket.close(Close::new(CloseCause::Failed));
        assert_eq!(socket.end().unwrap().code(), 4001);
        settle().await;
        client.read(true);
        settle().await;
        let frames = client.frames();
        assert_eq!(frames.len(), 201);
        assert_eq!(frames[199], Frame::text("199"));
        assert_eq!(frames[200], Frame::close(4001, "goodbye"));
        assert!(!client.finished(), "the client's Close is awaited");
        // Messages that cross it are read past, and pings not answered.
        client.send(
            [
                frame(TEXT, b"crossing"),
                frame(PING, b"?"),
                close_frame(4001, ""),
            ]
            .concat(),
        );
        settle().await;
        assert!(client.finished() && !client.dropped());
        assert_eq!(client.frames(), []);
        client.end();
        let end = socket.end().unwrap();
        let finished = let_go(&client, socket, connection).await;
        assert!(finished.clean);
        assert_eq!(finished.end, end);
    });
}

#[test]
fn every_cause_is_sent_with_its_code() {
    paused(async {
        let code = |c| CloseCode::new(c).unwrap();
        for (cause, expected) in [
            (CloseCause::Finished(CloseCode::NORMAL), 1000),
            (CloseCause::Finished(code(3000)), 3000),
            (CloseCause::Shutdown, 1001),
            (CloseCause::WrongKind, 1003),
            (CloseCause::Invalid, 1007),
            (CloseCause::Denied, 1008),
            (CloseCause::TooLarge, 1009),
            (CloseCause::Failed, 1011),
            (CloseCause::Overflow, 1013),
            (CloseCause::Protocol, 1002),
        ] {
            let (client, socket, connection) = start(config());
            socket.close(Close::with_reason(cause, "why").unwrap());
            settle().await;
            assert_eq!(client.frames(), [Frame::close(expected, "why")]);
            assert_eq!(
                ending(&socket),
                (EndCause::Server(cause), expected, "why".to_owned())
            );
            client.send(close_frame(expected, ""));
            client.end();
            assert!(let_go(&client, socket, connection).await.clean);
        }
    });
}

#[test]
fn what_no_close_frame_may_carry_cannot_be_built() {
    for code in [0, 999, 1004, 1005, 1006, 1015, 1016, 2999, 5000, u16::MAX] {
        assert_eq!(Close::requested(code, ""), Err(CloseError::Code(code)));
    }
    let long = "x".repeat(124);
    assert_eq!(
        Close::with_reason(CloseCause::Denied, long.as_str()),
        Err(CloseError::Reason(124))
    );
    // 123 bytes, not characters.
    assert!(Close::with_reason(CloseCause::Denied, &long[..123]).is_ok());
    assert_eq!(
        Close::with_reason(CloseCause::Denied, "é".repeat(62)),
        Err(CloseError::Reason(124))
    );
}

#[test]
fn a_handler_that_vanishes_has_failed() {
    paused(async {
        let (client, socket, _connection) = start(config());
        socket.send(text("last words")).unwrap();
        drop(socket);
        settle().await;
        assert_eq!(
            client.frames(),
            [Frame::text("last words"), Frame::close(1011, "")]
        );
    });
}

#[test]
fn a_clients_close_is_answered_once_with_its_code() {
    paused(async {
        for (payload, code, reason, answer) in [
            (
                close_payload(1000, "bye"),
                1000,
                "bye",
                close_payload(1000, ""),
            ),
            (close_payload(4999, ""), 4999, "", close_payload(4999, "")),
            (vec![], 1005, "", vec![]),
        ] {
            let (client, socket, connection) = start(config());
            let events = socket.events();
            client.send(
                [
                    frame(TEXT, b"before"),
                    frame(PING, b"!"),
                    frame(CLOSE, &payload),
                    frame(TEXT, b"after"),
                    frame(PING, b"?"),
                    close_frame(1001, "again"),
                ]
                .concat(),
            );
            settle().await;
            assert!(events.is_closed(), "work that waits learns of it at once");
            assert_eq!(
                client.frames(),
                [Frame::new(PONG, "!"), Frame::new(CLOSE, answer)]
            );
            assert!(client.finished());
            // The message before it is the handler's still, and the last.
            assert_eq!(socket.message().await, Some(text("before")));
            assert_eq!(socket.message().await, None);
            assert_eq!(ending(&socket), (EndCause::Client, code, reason.to_owned()));
            // The handler's own close comes too late to change anything.
            socket.close(normal());
            assert_eq!(socket.end().unwrap().cause(), EndCause::Client);
            client.end();
            assert!(let_go(&client, socket, connection).await.clean);
            assert_eq!(client.frames(), []);
        }
    });
}

#[test]
fn a_clients_close_is_answered_between_the_fragments_of_a_message() {
    paused(async {
        let (client, socket, connection) = start(config());
        client.read(false);
        socket.send(binary(vec![1; 1 << 20])).unwrap();
        settle().await;
        client.send(close_frame(1001, ""));
        settle().await;
        client.read(true);
        settle().await;
        let frames = client.frames();
        assert!(frames.len() <= 3, "{} frames", frames.len());
        assert_eq!(frames.last(), Some(&Frame::close(1001, "")));
        client.end();
        assert!(let_go(&client, socket, connection).await.clean);
    });
}

#[test]
fn an_answer_that_does_not_come_is_awaited_for_a_time() {
    paused(async {
        let started = Instant::now();
        let (client, socket, connection) = start(config());
        socket.close(normal());
        let end = ending(&socket);
        drop(socket);
        // It goes on talking, and never closes.
        let talk = async {
            loop {
                client.send(frame(BIN, &[0; 1000]));
                sleep(secs(1)).await;
            }
        };
        let finished = tokio::select! {
            f = connection => f.unwrap(),
            () = talk => unreachable!(),
        };
        assert!(!finished.clean);
        let waited = started.elapsed();
        assert!(
            waited >= secs(10) && waited < secs(15),
            "it took {waited:?}"
        );
        assert_eq!(client.frames(), [Frame::close(1000, "")]);
        assert!(client.finished(), "its stream is ended all the same");
        assert_eq!(client.unread(), 0, "and nothing left unread");
        let cause = EndCause::Server(CloseCause::Finished(CloseCode::NORMAL));
        assert_eq!(end, over(cause, 1000));
        assert_eq!(finished.end.cause(), cause);
    });
}

#[test]
fn a_close_nobody_takes_is_given_up() {
    paused(async {
        let (client, socket, connection) = start(config());
        client.read(false);
        socket.send(text("in the way")).unwrap();
        // The time begins with the close, not with what went before it.
        sleep(secs(25)).await;
        socket.close(normal());
        drop(socket);
        let started = Instant::now();
        let finished = connection.await.unwrap();
        assert!(!finished.clean && client.dropped());
        let waited = started.elapsed();
        assert!(
            waited >= secs(10) && waited < secs(11),
            "it took {waited:?}"
        );
    });
}

#[test]
fn a_closing_that_ends_badly_leaves_the_turn_its_exchange() {
    // However the handshake comes to nothing, the turn may go on, and what
    // counts it and reaches it at a shutdown is the exchange, which lasts as
    // long as the transport.
    #[derive(Clone, Copy, Debug)]
    enum How {
        /// Takes nothing.
        Deaf,
        /// Takes the message and not the Close behind it.
        TakesTheMessage,
        /// Is lost while the Close waits.
        Lost,
        /// Takes the Close and says nothing, nor ends its side.
        Silent,
        /// Answers, over a transport that never ends.
        Unending,
        /// Answers and never ends its side.
        Lingers,
    }
    use How::*;
    for how in [Deaf, TakesTheMessage, Lost, Silent, Unending, Lingers] {
        paused(async {
            let (client, socket, connection) = start(config());
            match how {
                Deaf | Lost => client.read(false),
                TakesTheMessage => client.make_room(2 + 10),
                Unending => client.never_ends(),
                Silent | Lingers => {}
            }
            socket.send(text("in the way")).unwrap();
            socket.close(normal());
            settle().await;
            match how {
                Lost => client.fail(),
                Unending | Lingers => client.send(close_frame(1000, "")),
                Deaf | TakesTheMessage | Silent => {}
            }
            // Longer than all the waits of a closing together.
            sleep(secs(60)).await;
            let taken = match how {
                Deaf | Lost => vec![],
                TakesTheMessage => vec![Frame::text("in the way")],
                Silent | Unending | Lingers => {
                    vec![Frame::text("in the way"), Frame::close(1000, "")]
                }
            };
            assert_eq!(client.frames(), taken, "{how:?}");
            let cause = EndCause::Server(CloseCause::Finished(CloseCode::NORMAL));
            assert_eq!(ending(&socket), over(cause, 1000), "{how:?}");
            // Nothing but the turn was left to wait for.
            let finished = let_go(&client, socket, connection).await;
            assert_eq!(finished.clean, matches!(how, Unending | Lingers), "{how:?}");
        });
    }
}

#[test]
fn a_close_waits_for_the_last_fragment_of_a_long_message() {
    paused(async {
        let (client, socket, _connection) = start(config());
        client.read(false);
        socket.send(text("first")).unwrap();
        settle().await;
        socket.send(binary(vec![1; 40_000])).unwrap();
        socket.close(normal());
        settle().await;
        client.read(true);
        settle().await;
        let frames = client.frames();
        let kinds: Vec<_> = frames.iter().map(|f| (f.op, f.fin)).collect();
        assert_eq!(
            kinds,
            [
                (TEXT, true),
                (BIN, false),
                (CONT, false),
                (CONT, true),
                (CLOSE, true)
            ]
        );
        assert_eq!(
            frames.iter().map(|f| f.payload.len()).sum::<usize>(),
            5 + 40_000 + 2
        );
    });
}

#[test]
fn a_client_that_closes_while_the_servers_close_waits_is_told_nothing_more() {
    paused(async {
        let (client, socket, connection) = start(config());
        client.read(false);
        for _ in 0..10 {
            socket.send(binary(vec![1; 40_000])).unwrap();
        }
        settle().await;
        socket.close(normal());
        settle().await;
        client.send(close_frame(1001, ""));
        settle().await;
        client.read(true);
        settle().await;
        client.end();
        assert!(let_go(&client, socket, connection).await.clean);
        // What the transport held already, and the server's Close.
        let mut frames = client.frames();
        assert_eq!(frames.pop(), Some(Frame::close(1000, "")));
        let sent: usize = frames.iter().map(|f| f.payload.len()).sum();
        assert!(sent < 40_000, "{sent} bytes were sent to it");
    });
}

#[test]
fn a_client_that_is_slow_to_read_gets_every_message_and_the_close() {
    paused(async {
        let (client, socket, connection) = start(config());
        client.read(false);
        for i in 0..20 {
            socket.send(binary(vec![i; 15_000])).unwrap();
        }
        settle().await;
        socket.close(normal());
        // It takes a little every eight seconds: longer than any one wait,
        // and it moves.
        let mut frames = Vec::new();
        while !frames.contains(&Frame::close(1000, "")) {
            sleep(secs(8)).await;
            client.read(true);
            tokio::task::yield_now().await;
            client.read(false);
            frames.extend(client.frames());
        }
        assert_eq!(frames.len(), 21);
        client.send(close_frame(1000, ""));
        client.end();
        client.read(true);
        assert!(let_go(&client, socket, connection).await.clean);
    });
}

/// A client that takes `rate` bytes a second, with a kernel between it and
/// the server that holds `holds` bytes for it, also when the server has let
/// go of the connection. Reads until `enough` and gives the frames, its
/// answers to pings sent as it comes to them.
async fn read_slowly(
    client: &Client,
    holds: usize,
    rate: usize,
    enough: impl Fn(&Frame) -> bool,
) -> Vec<Frame> {
    client.make_room(holds);
    let (mut held, mut read, mut frames) = (VecDeque::new(), Vec::new(), Vec::new());
    while !frames.iter().any(&enough) {
        sleep(secs(1)).await;
        held.extend(client.bytes());
        assert!(
            !(client.dropped() && held.is_empty()),
            "given up after {} frames",
            frames.len()
        );
        let taken = rate.min(held.len());
        read.extend(held.drain(..taken));
        client.make_room(taken);
        for f in read_frames(&mut read) {
            if f.op == PING {
                client.send(frame(PONG, b""));
            }
            frames.push(f);
        }
    }
    frames
}

#[test]
fn a_burst_and_the_close_reach_a_client_that_takes_a_little_at_a_time() {
    paused(async {
        // More messages than may wait, from one turn: those there was no
        // place for were handed on. They take the client far longer than the
        // closing may stand still, which it does not: something is taken
        // every second.
        let (client, socket, connection) = start(config());
        client.make_room(0);
        settle().await;
        for _ in 0..10 {
            socket.send(binary([1; 8000])).unwrap();
        }
        for _ in 0..OUTBOX_MAX {
            socket.send(text("small")).unwrap();
        }
        socket.close(normal());
        let frames = read_slowly(&client, 8192, 4096, |f| f.op == CLOSE).await;
        assert_eq!(frames.len(), 10 + OUTBOX_MAX + 1);
        client.send(close_frame(1000, ""));
        client.end();
        assert!(let_go(&client, socket, connection).await.clean);
    });
}

#[test]
fn a_client_that_takes_four_kib_within_each_wait_is_not_given_up() {
    // Not one that takes more at a time either, evenly or not: what it is
    // handed at once must not grow beyond what it is sure to take in time.
    // Nor when something else wakes the connection during a wait, just
    // before its end: how long the client took counts from its beginning.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Meanwhile {
        Nothing,
        ClientSpeaks,
        ServerSends,
    }
    use Meanwhile::*;
    let meanwhiles = [
        (false, Nothing),
        (false, ClientSpeaks),
        (false, ServerSends),
        (true, Nothing),
        (true, ClientSpeaks),
    ];
    let steady: [&[usize]; 7] = [
        &[4096],
        &[5000],
        &[6000],
        &[8192],
        &[12_288],
        &[16_400],
        &[50_000, 4096, 4096, 4096, 4096, 4096],
    ];
    for (closing, meanwhile) in meanwhiles {
        for takes in steady {
            paused(async {
                let what = format!("{takes:?}, closing: {closing}, {meanwhile:?}");
                let (client, socket, connection) = start(config());
                client.make_room(0);
                settle().await;
                socket.send(binary(vec![1; 150_000])).unwrap();
                for _ in 0..50 {
                    socket.send(binary(vec![2; 1000])).unwrap();
                }
                // Just within the wait for a ping's answer, or for the Close
                // to go on.
                let wait = if closing {
                    socket.close(normal());
                    secs(9)
                } else {
                    secs(29)
                };
                let (mut bytes, mut close, mut all) = (0, false, 200_000);
                for room in takes.iter().cycle() {
                    sleep(wait - Duration::from_millis(300)).await;
                    match meanwhile {
                        Nothing => {}
                        ClientSpeaks => client.send(frame(PONG, b"")),
                        ServerSends => {
                            socket.send(binary([3])).unwrap();
                            all += 1;
                        }
                    }
                    sleep(Duration::from_millis(300)).await;
                    assert!(!connection.is_finished(), "{what}: after {bytes}");
                    assert_eq!(socket.end().is_some(), closing, "{what}: after {bytes}");
                    client.make_room(*room);
                    settle().await;
                    for f in client.frames() {
                        match f.op {
                            PING => client.send(frame(PONG, b"")),
                            CLOSE => close = true,
                            _ => bytes += f.payload.len(),
                        }
                    }
                    if bytes == all && close == closing {
                        break;
                    }
                }
            });
        }
    }
}

#[test]
fn a_client_that_reads_fast_costs_no_more_writes_than_there_are_fragments() {
    // One that takes everything at once, and one whose kernel is full now and
    // then, for a moment: each time a few small writes tell that it is not
    // slow. So also one that was slow over a message before, and has it all.
    const LEN: usize = 4 << 20;
    const FRAGMENTS: usize = LEN / (16 * 1024);
    let kinds = [
        (false, None, FRAGMENTS + 5),
        (false, Some(200_000), 2 * FRAGMENTS),
        (true, Some(200_000), 2 * FRAGMENTS),
    ];
    for (was_slow, room, most) in kinds {
        paused(async {
            let (client, socket, _connection) = start(config());
            if was_slow {
                client.make_room(0);
                settle().await;
                socket.send(binary(vec![1; 30_000])).unwrap();
                sleep(secs(20)).await;
                client.make_room(40_000);
                settle().await;
                let frames = client.frames();
                let bytes: usize = frames.iter().map(|f| f.payload.len()).sum();
                assert_eq!(bytes, 30_000);
            }
            let before = client.writes();
            for _ in 0..4 {
                socket.send(binary(vec![1; LEN / 4])).unwrap();
            }
            let mut bytes = 0;
            while bytes < LEN {
                if let Some(room) = room {
                    client.make_room(room);
                }
                sleep(Duration::from_millis(20)).await;
                let frames = client.frames();
                bytes += frames.iter().map(|f| f.payload.len()).sum::<usize>();
            }
            let writes = client.writes() - before;
            assert!(writes <= most, "{was_slow}, {room:?}: {writes}");
        });
    }
}

#[test]
fn a_long_message_arrives_whole_though_a_ping_lies_behind_a_minute_of_it() {
    // What the kernel holds takes the client 16 seconds, or 64, twice what
    // an answer may. Meanwhile the client is seen to take the rest. Once the
    // last of it is handed over nothing is seen any more, and an answer that
    // lies further behind than 30 seconds comes too late.
    for (holds, stays) in [(128 * 1024, true), (512 * 1024, false)] {
        paused(async {
            let (client, socket, connection) = start(config());
            const LEN: usize = 2 << 20;
            socket.send(binary(vec![1; LEN])).unwrap();
            let whole = |f: &Frame| f.fin && f.op == CONT;
            let frames = read_slowly(&client, holds, 8 * 1024, whole).await;
            let bytes: usize = frames.iter().map(|f| f.payload.len()).sum();
            assert_eq!(bytes, LEN);
            assert!(frames.iter().any(|f| f.op == PING));
            settle().await;
            assert_eq!(socket.end().is_none(), stays);
            if !stays {
                let end = let_go(&client, socket, connection).await.end;
                assert_eq!(end.cause(), EndCause::Unanswered);
            }
        });
    }
}

#[test]
fn a_client_that_floods_a_closing_connection_is_read_so_far_and_no_farther() {
    paused(async {
        let started = Instant::now();
        let (client, socket, connection) = start(config());
        settle().await;
        socket.close(normal());
        let chunk = frame(BIN, &vec![0; 60_000]);
        for _ in 0..1000 {
            client.send(chunk.clone());
        }
        let finished = let_go(&client, socket, connection).await;
        assert!(!finished.clean && client.finished());
        let read = 1000 * chunk.len() - client.unread();
        assert!(
            read >= 16 << 20 && read <= (16 << 20) + chunk.len(),
            "{read} bytes were read"
        );
        assert!(started.elapsed() < secs(1));

        // One that reads nothing, so that the Close cannot go out.
        let (client, socket, connection) = start(config());
        client.read(false);
        socket.send(text("in the way")).unwrap();
        settle().await;
        socket.close(normal());
        for _ in 0..1000 {
            client.send(chunk.clone());
        }
        sleep(secs(9)).await;
        assert!(!connection.is_finished());
        let read = 1000 * chunk.len() - client.unread();
        assert!(
            read >= 16 << 20 && read <= (16 << 20) + chunk.len(),
            "{read} bytes were read"
        );
        drop(socket);
        assert!(!connection.await.unwrap().clean);
        assert!(client.dropped() && started.elapsed() < secs(11));
    });
}

#[test]
fn both_sides_may_close_at_once() {
    paused(async {
        let (client, socket, connection) = start(config());
        settle().await;
        client.send(close_frame(3001, "mine"));
        socket.close(Close::requested(3002, "ours").unwrap());
        settle().await;
        // One Close each; the server's own code, for it had decided.
        assert_eq!(client.frames(), [Frame::close(3002, "ours")]);
        assert_eq!(socket.end().unwrap().code(), 3002);
        client.end();
        assert!(let_go(&client, socket, connection).await.clean);
    });
}

// ---------------------------------------------------------------------------
// Breaches

#[test]
fn a_breach_closes_with_its_code_and_messages_before_it_are_given() {
    paused(async {
        for (bytes, cause, code, framed) in [
            (frame(TEXT, b"caf\xe9"), CloseCause::Invalid, 1007, true),
            (
                head(0x80 | BIN, LIMIT as u64 + 1),
                CloseCause::TooLarge,
                1009,
                true,
            ),
            (vec![0x81, 0x01, b'x'], CloseCause::Protocol, 1002, false),
            (vec![0xc1], CloseCause::Protocol, 1002, false),
            (vec![0x83], CloseCause::Protocol, 1002, false),
            (frame(CONT, b""), CloseCause::Protocol, 1002, false),
            (close_frame(1006, ""), CloseCause::Protocol, 1002, false),
            (
                frame(CLOSE, b"\x03\xe8\xff"),
                CloseCause::Invalid,
                1007,
                false,
            ),
        ] {
            let started = Instant::now();
            let (client, socket, connection) = start(config());
            client.send([frame(TEXT, b"good"), bytes.clone()].concat());
            settle().await;
            assert_eq!(client.frames(), [Frame::close(code, "")], "{bytes:x?}");
            assert!(socket.events().is_closed());
            assert_eq!(socket.message().await, Some(text("good")));
            assert_eq!(socket.message().await, None);
            assert_eq!(ending(&socket), over(EndCause::Server(cause), code));
            // Where the frames can still be told apart the client's Close is
            // awaited; where not, or it was the breach, only its end.
            assert_eq!(client.finished(), !framed, "{bytes:x?}");
            drop(socket);
            connection.await.unwrap();
            let waited = started.elapsed();
            let expected = if framed { secs(12) } else { secs(2) };
            assert!(
                waited >= expected && waited < expected + secs(1),
                "{bytes:x?}: {waited:?}"
            );
        }
    });
}

#[test]
fn what_was_said_before_a_breach_reaches_the_client() {
    // An echo, and messages that come in one piece with the breach or apart
    // from it: the client sees the same.
    for (shared_task, apart) in [(true, false), (false, false), (true, true), (false, true)] {
        paused(async {
            let (client, socket, connection) = open(config());
            let echo = async move {
                while let Some(message) = socket.message().await {
                    let _ = socket.send(message);
                }
                assert_eq!(
                    ending(&socket),
                    over(EndCause::Server(CloseCause::Protocol), 1002)
                );
            };
            if shared_task {
                tokio::task::spawn_local(async { tokio::join!(echo, connection) });
            } else {
                tokio::task::spawn_local(connection);
                tokio::task::spawn_local(echo);
            }
            let messages = [frame(TEXT, b"one"), frame(TEXT, b"two")].concat();
            let breach = frame(3, b"");
            if apart {
                client.send(messages);
                settle().await;
                client.send(breach);
            } else {
                client.send([messages, breach].concat());
            }
            settle().await;
            assert_eq!(
                client.frames(),
                [
                    Frame::text("one"),
                    Frame::text("two"),
                    Frame::close(1002, "")
                ],
                "one task: {shared_task}, apart: {apart}"
            );
        });
    }
}

#[test]
fn messages_queued_go_out_before_a_breach_is_answered_unless_the_client_has_closed() {
    paused(async {
        for (bytes, code, closes) in [
            (vec![0xc1], 1002, false),
            (frame(TEXT, b"\xff"), 1007, false),
            (close_frame(1005, ""), 1002, true),
            (frame(CLOSE, b"\x03"), 1002, true),
            (frame(CLOSE, b"\x03\xe8\xff"), 1007, true),
        ] {
            let (client, socket, _connection) = start(config());
            client.read(false);
            for _ in 0..100 {
                socket.send(binary([1; 5000])).unwrap();
            }
            settle().await;
            client.send(bytes.clone());
            settle().await;
            client.read(true);
            settle().await;
            let mut frames = client.frames();
            assert_eq!(frames.pop(), Some(Frame::close(code, "")), "{bytes:x?}");
            if closes {
                assert!(frames.len() < 10, "{bytes:x?}: {}", frames.len());
            } else {
                assert_eq!(frames.len(), 100, "{bytes:x?}");
            }
        }
    });
}

#[test]
fn a_busy_handler_does_not_delay_the_answer_to_a_breach() {
    paused(async {
        let started = Instant::now();
        let (client, socket, _connection) = start(config());
        client.send([frame(TEXT, b"one"), frame(TEXT, b"two"), frame(3, b"")].concat());
        socket.events().closed().await;
        assert_eq!(started.elapsed(), Duration::ZERO);
        settle().await;
        assert_eq!(client.frames(), [Frame::close(1002, "")]);
        assert_eq!(take(&socket), (vec![text("one"), text("two")], true));
    });
}

#[test]
fn a_message_too_large_is_read_past_to_the_clients_close() {
    paused(async {
        let (client, socket, connection) = start(config());
        let size = 3 * LIMIT;
        client.send(head(0x80 | BIN, size as u64));
        settle().await;
        assert_eq!(client.frames(), [Frame::close(1009, "")]);
        for _ in 0..size / 1024 {
            client.send(vec![0; 1024]);
        }
        client.send(close_frame(1009, "sorry"));
        client.end();
        let cause = EndCause::Server(CloseCause::TooLarge);
        assert_eq!(ending(&socket), over(cause, 1009));
        assert!(let_go(&client, socket, connection).await.clean);
    });
}

// ---------------------------------------------------------------------------
// The client gone

#[test]
fn a_departure_is_told_at_once_and_the_rest_is_read_first() {
    // The HTTP/1.1 driver sees the end of the stream before anybody has read
    // what comes ahead of it.
    paused(async {
        for closed in [true, false] {
            let (client, socket, connection) = start(config());
            settle().await;
            // More than the unread messages may cost: the reading has stopped.
            for _ in 0..100 {
                client.send(frame(BIN, &[1; 1000]));
            }
            if closed {
                client.send(close_frame(1001, "leaving"));
            }
            client.end();
            settle().await;
            assert!(client.unread() > 0);
            let events = socket.events();
            assert!(!events.is_closed());
            client.signals.close();
            settle().await;
            assert!(events.is_closed(), "told while messages are unread");
            assert_eq!(socket.end(), None, "how it ended is not known yet");
            // Even much later, for the handler is the slow one.
            sleep(secs(600)).await;
            assert_eq!(socket.end(), None);
            for _ in 0..100 {
                assert_eq!(socket.message().await, Some(binary([1; 1000])));
            }
            assert_eq!(socket.message().await, None);
            let expected = if closed {
                (EndCause::Client, 1001, "leaving".to_owned())
            } else {
                over(EndCause::Lost, 1006)
            };
            assert_eq!(ending(&socket), expected);
            let finished = let_go(&client, socket, connection).await;
            assert_eq!(finished.clean, closed);
        }
    });
}

#[test]
fn a_connection_that_fails_is_lost() {
    paused(async {
        let (client, socket, connection) = start(config());
        client.send(frame(TEXT, b"before"));
        client.fail();
        settle().await;
        assert!(socket.events().is_closed());
        assert_eq!(socket.message().await, Some(text("before")));
        assert_eq!(socket.message().await, None);
        assert_eq!(ending(&socket), over(EndCause::Lost, 1006));
        let finished = let_go(&client, socket, connection).await;
        assert!(!finished.clean);
        assert_eq!(client.frames(), []);
    });
}

#[test]
fn an_exchange_that_closes_with_a_silent_stream_does_not_last() {
    // A driver that has given the exchange up, whatever its stream says.
    paused(async {
        for speaks in [false, true] {
            let (client, socket, connection) = start(config());
            sleep(secs(25)).await;
            client.signals.close();
            settle().await;
            let closed = Instant::now();
            assert!(socket.events().is_closed());
            // What the client said last has its time to come, counted from
            // here.
            sleep(secs(9)).await;
            assert_eq!(socket.end(), None);
            if speaks {
                client.send(close_frame(1001, ""));
                settle().await;
                assert_eq!(ending(&socket), over(EndCause::Client, 1001));
                client.end();
            }
            let cause = if speaks {
                EndCause::Client
            } else {
                EndCause::Lost
            };
            while socket.message().await.is_some() {}
            assert!(closed.elapsed() < secs(11));
            let finished = let_go(&client, socket, connection).await;
            assert_eq!(finished.end.cause(), cause);
        }
    });
}

#[test]
fn a_connection_dropped_is_lost_to_its_handler() {
    paused(async {
        let (client, socket, connection) = open(config());
        let events = socket.events();
        drop(connection);
        assert!(client.dropped() && events.is_closed());
        assert_eq!(socket.message().await, None);
        assert_eq!(ending(&socket), over(EndCause::Lost, 1006));
    });
}

/// Counts how often it is woken.
#[derive(Default)]
struct Wakes(std::sync::atomic::AtomicUsize);

impl std::task::Wake for Wakes {
    fn wake(self: std::sync::Arc<Self>) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

#[test]
fn a_connection_that_is_over_wakes_nobody() {
    // The handler goes on in the same task, with the socket in its hands:
    // a timer left behind would poll it for nothing. That it has let go of
    // the socket is all there is left to hear.
    paused(async {
        let wakes = std::sync::Arc::new(Wakes::default());
        let count = || wakes.0.load(std::sync::atomic::Ordering::Relaxed);
        let waker = std::task::Waker::from(wakes.clone());
        let mut cx = Context::from_waker(&waker);
        for leaves in [false, true] {
            let (client, socket, connection) = open(config());
            let mut connection = std::pin::pin!(connection);
            assert!(connection.as_mut().poll(&mut cx).is_pending());
            if leaves {
                client.fail();
            } else {
                client.send(close_frame(1000, ""));
                client.end();
            }
            // As often as it asks for, until it rests.
            let mut before = usize::MAX;
            while before != count() {
                before = count();
                assert!(connection.as_mut().poll(&mut cx).is_pending());
            }
            assert!(socket.end().is_some());
            advance(secs(3600)).await;
            settle().await;
            assert_eq!(count(), before);
            drop(socket);
            assert_eq!(count(), before + 1);
            assert!(connection.as_mut().poll(&mut cx).is_ready());
        }
    });
}

/// Where a connection stands when a half of it is dropped.
#[derive(Clone, Copy, Debug)]
enum At {
    /// Not polled yet.
    Fresh,
    Open,
    /// Not reading, for the handler's sake.
    Stalled,
    /// Its messages wait, for the client reads nothing.
    Queued,
    /// The server's Close waits behind them.
    Closing,
    /// The client's Close is awaited.
    Waiting,
    /// The client's end of the stream is awaited.
    Lingering,
    /// The client is gone, and its last messages wait for the handler.
    Left,
    /// Nothing is left but to let go of the socket.
    Over,
}

async fn bring(at: At) -> (Client, Socket, tokio::task::JoinHandle<Finished>) {
    let (client, socket, connection) = start(config());
    if matches!(at, At::Fresh) {
        return (client, socket, connection);
    }
    settle().await;
    match at {
        At::Fresh | At::Open => {}
        At::Stalled => client.send(frame(BIN, &[1; 1000]).repeat(200)),
        At::Queued | At::Closing => {
            client.read(false);
            for _ in 0..100 {
                socket.send(binary([1; 10_000])).unwrap();
            }
        }
        At::Waiting | At::Lingering => {}
        At::Left => {
            client.send(frame(BIN, &[1; 1000]).repeat(200));
            settle().await;
            client.fail();
            client.signals.close();
        }
        At::Over => {
            client.send(close_frame(1000, ""));
            client.end();
        }
    }
    if matches!(at, At::Closing | At::Waiting | At::Lingering) {
        settle().await;
        socket.close(normal());
    }
    if matches!(at, At::Lingering) {
        client.send(close_frame(1000, ""));
    }
    settle().await;
    assert!(!connection.is_finished(), "{at:?}");
    (client, socket, connection)
}

#[test]
fn either_half_may_go_first_wherever_the_connection_stands() {
    paused(async {
        for at in [
            At::Fresh,
            At::Open,
            At::Stalled,
            At::Queued,
            At::Closing,
            At::Waiting,
            At::Lingering,
            At::Left,
            At::Over,
        ] {
            // The handler first. The connection ends by itself, within its
            // bounds, though the client does nothing for it.
            let (client, socket, connection) = bring(at).await;
            let (events, before) = (socket.events(), socket.end());
            drop(socket);
            let started = Instant::now();
            let finished = connection.await.unwrap();
            assert!(started.elapsed() < secs(33), "{at:?}");
            assert!(client.dropped() && events.is_closed(), "{at:?}");
            let left = EndCause::Server(CloseCause::Failed);
            let cause = before.map_or(left, |end| end.cause());
            assert_eq!(finished.end.cause(), cause, "{at:?}");

            // The connection first. The transport goes with it, and what is
            // left of the socket says so.
            let (client, socket, connection) = bring(at).await;
            let before = socket.end();
            connection.abort();
            settle().await;
            assert!(client.dropped(), "{at:?}");
            let end = socket.end().expect("the connection has ended");
            match before {
                Some(before) => assert_eq!(end, before, "{at:?}"),
                None => {
                    assert_eq!(end.cause(), EndCause::Lost, "{at:?}");
                    assert!(socket.events().is_closed(), "{at:?}");
                }
            }
            while socket.message().await.is_some() {}
            assert_eq!(socket.send(text("late")), Err(SendError::Closed), "{at:?}");
            socket.close(normal());
            assert_eq!(socket.end(), Some(end), "{at:?}");
        }
    });
}

// ---------------------------------------------------------------------------
// Shutdown (§11.8)

#[test]
fn shutdown_closes_with_1001_and_leaves_the_turn_in_progress_alone() {
    paused(async {
        let (client, socket, connection) = start(config());
        client.send(frame(TEXT, b"unread"));
        settle().await;
        socket.send(text("queued before")).unwrap();
        let deadline = std::time::Instant::now() + secs(30);
        client.signals.shutdown(deadline);
        settle().await;
        assert_eq!(
            client.frames(),
            [Frame::text("queued before"), Frame::close(1001, "")]
        );
        assert_eq!(
            ending(&socket),
            over(EndCause::Server(CloseCause::Shutdown), 1001)
        );
        assert_eq!(socket.message().await, None);
        client.send(close_frame(1001, ""));
        client.end();
        client.signals.close();
        sleep(secs(29)).await;
        // The turn may run on to the deadline: its client answered a Close,
        // and did not leave it.
        let events = socket.events();
        assert!(!events.is_closed());
        assert_eq!(events.shutdown_deadline(), Some(deadline));
        // The exchange lasts as long as it does, or the server would not
        // wait for it.
        assert!(client.finished());
        assert!(let_go(&client, socket, connection).await.clean);
        assert!(events.is_closed(), "nobody waits on it for ever");
    });
}

#[test]
fn a_turn_is_cancelled_when_the_grace_period_ends_and_the_exchange_waits_for_it() {
    // Whatever its client has done by then.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum By {
        /// It answered the Close and left, and the driver has seen it go.
        Leaving,
        /// It answered and left on a stream of a connection that goes on.
        Answering,
        /// It read the Close, and that is all.
        Silence,
        /// It reads nothing, and messages are in the way of the Close.
        Deafness,
    }
    paused(async {
        for by in [By::Leaving, By::Answering, By::Silence, By::Deafness] {
            let (client, socket, connection) = start(config());
            if by == By::Deafness {
                client.read(false);
                socket.send(binary([1; 100_000])).unwrap();
            }
            settle().await;
            let began = Instant::now();
            // Sooner than a client is given up that does not do its part.
            client.signals.shutdown((began + secs(5)).into_std());
            settle().await;
            if matches!(by, By::Leaving | By::Answering) {
                assert_eq!(client.frames(), [Frame::close(1001, "")], "{by:?}");
                client.send(close_frame(1001, ""));
                client.end();
            }
            settle().await;
            if by == By::Leaving {
                client.signals.close();
            } else {
                // The drain closes what is open at the deadline.
                sleep(secs(4)).await;
                assert!(!socket.events().is_closed(), "{by:?}");
                sleep(secs(1)).await;
                client.signals.close();
            }
            socket.events().closed().await;
            let after = began.elapsed();
            assert!(after >= secs(5) && after < secs(6), "{by:?}: {after:?}");
            settle().await;
            // It unwinds, with the exchange still open and nothing more
            // written.
            assert!(!client.dropped() && !connection.is_finished(), "{by:?}");
            client.frames();
            client.read(true);
            sleep(secs(3)).await;
            assert_eq!(client.frames(), [], "{by:?}");
            drop(socket);
            let finished = connection.await.unwrap();
            assert!(client.dropped(), "{by:?}");
            let cause = EndCause::Server(CloseCause::Shutdown);
            assert_eq!(finished.end.cause(), cause, "{by:?}");
            let answered = matches!(by, By::Leaving | By::Answering);
            assert_eq!(finished.clean, answered, "{by:?}");
        }
    });
}

#[test]
fn a_turn_whose_socket_was_closed_before_a_shutdown_still_hears_of_it() {
    // The handler has closed it, its client has answered and left, and the
    // work goes on: nothing cancels it but the end of the grace period, also
    // one that a second stop makes shorter.
    paused(async {
        for again in [false, true] {
            let (client, socket, connection) = start(config());
            socket.close(normal());
            client.send(close_frame(1000, ""));
            client.end();
            settle().await;
            client.signals.close();
            sleep(secs(3600)).await;
            let events = socket.events();
            assert!(!events.is_closed());
            let mut deadline = Instant::now() + secs(30);
            client.signals.shutdown(deadline.into_std());
            assert_eq!(events.shutdown().await, deadline.into_std());
            sleep(secs(4)).await;
            if again {
                deadline = Instant::now() + secs(5);
                client.signals.shutdown(deadline.into_std());
            }
            events.closed().await;
            let late = Instant::now() - deadline;
            assert!(late < Duration::from_millis(1100), "{late:?} late");
            assert_eq!(events.shutdown_deadline(), Some(deadline.into_std()));
            assert!(let_go(&client, socket, connection).await.clean);
        }
    });
}

#[test]
fn a_client_that_was_lost_before_a_shutdown_is_not_waited_for_beyond_it() {
    paused(async {
        // Its last words wait for a handler that does not come for them.
        let (client, socket, connection) = start(config());
        client.send(frame(BIN, &[1; 1000]).repeat(200));
        settle().await;
        client.signals.close();
        settle().await;
        assert_eq!(socket.end(), None);
        let began = Instant::now();
        client.signals.shutdown((began + secs(5)).into_std());
        while socket.end().is_none() {
            sleep(secs(1)).await;
        }
        assert!(began.elapsed() < secs(7));
        assert_eq!(ending(&socket), over(EndCause::Lost, 1006));
        assert!(socket.message().await.is_some(), "what was read is there");
        drop(socket);
        connection.await.unwrap();
        assert!(client.dropped());
    });
}

#[test]
fn a_socket_opened_when_the_grace_period_is_over_writes_nothing() {
    paused(async {
        let (client, socket, connection) = open(config());
        client.signals.shutdown(Instant::now().into_std());
        client.signals.close();
        let connection = tokio::task::spawn_local(connection);
        settle().await;
        assert_eq!(
            ending(&socket),
            over(EndCause::Server(CloseCause::Shutdown), 1001)
        );
        assert!(socket.events().is_closed());
        assert_eq!(client.frames(), []);
        drop(socket);
        assert!(!connection.await.unwrap().clean && client.dropped());
    });
}

#[test]
fn an_earlier_end_of_the_grace_period_is_passed_on() {
    paused(async {
        let (client, socket, _connection) = start(config());
        let now = std::time::Instant::now();
        client.signals.shutdown(now + secs(30));
        settle().await;
        client.signals.shutdown(now + secs(5));
        settle().await;
        assert_eq!(socket.events().shutdown_deadline(), Some(now + secs(5)));
    });
}

// ---------------------------------------------------------------------------
// The shared state

#[test]
fn a_waker_that_comes_back_at_once_finds_the_socket_free() {
    // Nothing is borrowed while a waker runs: this one uses the socket from
    // inside the connection's own poll.
    thread_local! {
        static SOCKET: RefCell<Option<Rc<Socket>>> = const { RefCell::new(None) };
        static WOKEN: Cell<u32> = const { Cell::new(0) };
    }
    struct Reenter;
    impl std::task::Wake for Reenter {
        fn wake(self: std::sync::Arc<Self>) {
            WOKEN.set(WOKEN.get() + 1);
            let socket = SOCKET.with_borrow(Clone::clone).unwrap();
            let _ = take(&socket);
            for _ in 0..OUTBOX_MAX + 10 {
                let _ = socket.send(text("from a waker"));
            }
            let _ = socket.end();
        }
    }
    paused(async {
        let (client, socket, connection) = open(config());
        let socket = Rc::new(socket);
        SOCKET.set(Some(socket.clone()));
        let waker = std::task::Waker::from(std::sync::Arc::new(Reenter));
        let mut cx = Context::from_waker(&waker);
        assert!(socket.poll_message(&mut cx).is_pending());
        client.send(frame(TEXT, b"hello"));
        let connection = tokio::task::spawn_local(connection);
        settle().await;
        assert_eq!(WOKEN.get(), 1);
        client.send(close_frame(1000, ""));
        client.end();
        SOCKET.set(None);
        drop(socket);
        connection.await.unwrap();
    });
}

#[test]
fn a_shared_payload_is_sent_to_many_and_let_go_of() {
    paused(async {
        let payload = Bytes::from(vec![5u8; 40_000]);
        let mut sockets = Vec::new();
        for _ in 0..10 {
            let (client, socket, connection) = start(config());
            socket.send(Message::Binary(payload.clone())).unwrap();
            sockets.push((client, socket, connection));
        }
        settle().await;
        for (client, ..) in &sockets {
            let frames = client.frames();
            assert_eq!(
                frames.iter().map(|f| f.payload.len()).sum::<usize>(),
                40_000
            );
        }
        assert!(payload.is_unique(), "no connection holds on to it");
    });
}
