//! WebSocket connections (§16.4, §16.5) over an upgraded stream.
//!
//! The drivers of `h1` and `h2` check the handshake and give an
//! [`Upgraded`] stream of bytes; this module makes it a connection of
//! messages. It knows neither which protocol carries it nor what a message
//! means: decoding, turns, guards, the origin check and topics belong to the
//! web runtime (T-ST-02).
//!
//! ```no_run
//! use ryo_http::api::{HeaderList, Request, Response};
//! use ryo_http::ws::{self, Close, CloseCause, CloseCode, Config};
//!
//! /// Called from `serve` for a request that offers the upgrade.
//! fn accept(request: Request<'_>, max_body: usize) -> Option<Response> {
//!     let events = request.events.clone();
//!     let (response, upgraded) = request.upgrade?.accept(HeaderList::new());
//!     // The stream is there once the driver has written `response`, so what
//!     // uses it outlives `serve`.
//!     tokio::task::spawn_local(async move {
//!         let Ok(io) = upgraded.await else { return };
//!         let (socket, connection) = ws::open(io, events, Config::new(max_body));
//!         let handler = async move {
//!             while let Some(message) = socket.message().await {
//!                 let _ = socket.send(message); // a message turn
//!             }
//!             socket.close(Close::new(CloseCause::Finished(CloseCode::NORMAL)));
//!         };
//!         tokio::join!(handler, connection);
//!     });
//!     Some(response)
//! }
//! ```
//!
//! # Who polls what
//!
//! [`open`] gives two halves on one thread, sharing state in an `Rc`:
//!
//! | Half | Held by | Touches |
//! |---|---|---|
//! | [`Connection`], a future | The task that runs the connection, until it completes | The transport, the exchange's [`Events`], the clock, the codec |
//! | [`Socket`] | The handler | The two queues, the ending |
//!
//! So a handler that waits on a statement for a minute does nothing for its
//! connection and needs to do nothing: `Connection` is polled by its own
//! wakers (input, output, timer, events, and a [`Socket`] that sent, closed
//! or made room) and answers pings, writes what is queued, keeps its timer
//! and notices that the client has left. The two may be joined in one task,
//! as above, or run in a task each. The one place where the handler touches
//! the transport is [`Socket::send`] with a full queue (below). A handler
//! does not wait for the connection's future with the socket in its hands:
//! that completes only once the socket is dropped (section The exchange).
//!
//! # Endings
//!
//! The first cause decides, once, and [`Socket::end`] gives it as an
//! [`End`]: a cause, a code and a reason.
//!
//! | What ends it | [`EndCause`] | Code | Queued messages | Unread messages |
//! |---|---|---|---|---|
//! | [`Socket::close`] | `Server`, the cause given | The cause's | Go out first | Given up |
//! | The last [`Socket`] dropped without it | `Server(Failed)` | 1011 | Go out first | Given up |
//! | The server's shutdown | `Server(Shutdown)` | 1001 | Go out first | Given up |
//! | One message too many queued | `Server(Overflow)` | 1013 | Given up | Given up |
//! | A message over `max_message` | `Server(TooLarge)` | 1009 | Go out first | Delivered |
//! | A text message that is not UTF-8 | `Server(Invalid)` | 1007 | Go out first | Delivered |
//! | Any other breach of RFC 6455 | `Server(Protocol)` | 1002 | Go out first | Delivered |
//! | A breach in the client's Close itself: its reason is not UTF-8, or its code or length is not allowed | `Server(Invalid)`, `Server(Protocol)` | 1007, 1002 | Given up: the client has closed | Delivered |
//! | The client's Close | `Client` | The client's, or 1005 | Given up | Delivered |
//! | The client gone without one | `Lost` | 1006 | Given up | Delivered |
//! | A ping not answered | `Unanswered` | 1006 | Given up | Delivered |
//!
//! *Delivered* means that messages that had arrived whole are still given by
//! [`Socket::message`] before its `None`. When some arrived in one piece with
//! a breach, the breach is held back for two turns of the thread's loop, so
//! that a handler that answers at once is heard, as it would have been had
//! the pieces come apart; one that is busy does not delay it. The web runtime
//! closes with the [`CloseCause`] that fits how a turn ended; only it knows
//! whether decoding failed or a guard refused.
//!
//! **The client gone.** When the driver sees the end of the stream it closes
//! the exchange's [`Events`] at once, and with them go the socket's own
//! ([`Socket::events`]). The last messages, and a Close, may not have been
//! read by then, so the stream is read to its end before the ending is
//! decided: a client that sent a Close and left has closed, and is not lost.
//!
//! **The closing handshake.** Each side sends one Close. The server's goes
//! out behind what the table lets out, and nothing follows it. A client's
//! Close is answered with its own code. Then the client's Close is awaited,
//! the sending side ended, and the client's end of the stream awaited in
//! turn: closing a TCP connection with bytes unread resets it, and the reset
//! can overtake the Close. What arrives meanwhile is read and discarded.
//! Every wait is bounded: [`Config::close_within`] (10 seconds) for the
//! transport to take anything of what is still to go out, as long again for
//! the client's Close, 2 seconds for its end of the stream, and 16 MiB
//! discarded in all. After a breach that leaves the framing unknown the
//! client's Close could not be recognised, so it is not waited for.
//!
//! The closing as a whole is not bounded: the Close waits behind every message
//! queued before it, and a client that takes a little of them within each
//! wait can draw that out for hours. Only the end of a shutdown's grace
//! period cuts it short. Who has to be done by a time of its own
//! (§26.10(6)) drops the [`Connection`] then, which ends it there and then.
//!
//! # The exchange
//!
//! An exchange lasts for as long as its stream is held, and the driver, the
//! listener and a shutdown know a turn by its exchange alone: they count it
//! among what one client may have at work, wait for it, and cancel it. A turn
//! may go on for long after its connection is over. So whatever ended that,
//! the [`Connection`] keeps the stream, with nothing left to do on it and no
//! timer, until the [`Socket`] is dropped, and completes then. Were the
//! stream let go of any sooner, a client could open a socket and leave it,
//! over and over, and have as many turns unwind at once as it likes (module
//! [`h2`](crate::h2), obligation 6), and a server that stops would leave them
//! behind.
//!
//! So a handler keeps its socket until all it does for the connection is
//! done, the turn after the last message included (§16.4(9)), and then lets
//! go of it. Work that goes on without the socket is part of no exchange: who
//! runs it lets the server know of it with a
//! [`Drain::exchange`](crate::shutdown::Drain::exchange) of its own. The
//! price is that a client whose connection was given up, because it did not
//! answer or did not finish the closing handshake, sees the end of its stream
//! only when the turn has unwound.
//!
//! # Shutdown
//!
//! §11.8 asks three things of a socket. It is closed, with 1001, as soon as
//! the exchange hears of the shutdown. A turn that is at work then runs on:
//! its client's answer to the Close does not cancel it, and
//! [`Socket::events`] gives it the deadline. And when the grace period ends
//! it is cancelled: the socket's events close. The last two hold for a turn
//! whose connection was over before the shutdown began as well.
//!
//! The end of the grace period also cuts the closing handshake short: the
//! waits above may be longer than what is left of it, or than a cancelled
//! turn has to unwind. (A second stop may end the grace period sooner. A
//! socket whose client had left before that hears of it up to a second late:
//! the events of a closed exchange wake nobody.)
//!
//! # Time
//!
//! All of it is tokio's clock, so a test can pause it.
//!
//! - **Traffic** is bytes received from the client, any bytes: the point of
//!   a ping is to know that somebody is there, and what the server writes
//!   proves nothing about that. After [`Config::ping_after`] (30 seconds)
//!   without any, one empty ping goes out.
//! - **An answer** is likewise any bytes received after the ping was due, its
//!   pong or not: a client in the middle of a long message is there. The
//!   client has [`Config::pong_within`] (30 seconds) from the moment the
//!   transport has taken the ping, or, while it takes nothing, from when it
//!   last did: a client that reads nothing for that long is gone too.
//!   Unanswered, the connection is over with no closing handshake, for there
//!   is nobody to complete it with.
//!
//! **A slow client is not a silent one.** What a client takes shows only in
//! that the transport takes more, and the transport says when it has taken all
//! it was handed, not how far it has come. So it is handed slices of what was
//! assembled, however long the message is and however many are waiting, and
//! their size follows the client:
//!
//! - After each wait for room the next slice is 4 KiB. For as long as the
//!   transport then takes them at once they grow, up to the chunk of 16 KiB:
//!   a client that reads fast is waited for too, whenever the kernel's buffer
//!   is full, and to cut everything small for it would cost more than twice
//!   the processor time.
//! - Once it was slow over a slice they stay at 4 KiB until it has taken all
//!   there is. Slow is a second or more: a tenth of the shorter of
//!   [`Config::pong_within`] and [`Config::close_within`].
//!
//! So a slow client that takes 4 KiB within each of the waits above, or as
//! much as the kernel frees at a time if that is more, is not given up. One
//! that was fast and turns slow has a whole chunk under way at that moment,
//! and must take that within one wait first.
//!
//! The answer to a ping has more time on the same evidence: behind the ping
//! lies what the kernel already held for the client, so when the transport
//! had no room and then has, the 30 seconds begin again. That it takes
//! something at once, by contrast, says only that there was room. And once
//! the last slice is handed over nothing shows any more: a client that needs
//! longer than the 30 seconds for what the kernel still holds is given up,
//! though it reads.
//!
//! **A slow handler is not a silent client.** Once unread messages cost
//! [`UNREAD_MAX`] (64 KiB; [`MESSAGE_COST`] is added to each payload) the
//! connection stops reading, the transport's windows fill, and the client's
//! sending slows. Its pong may then lie behind bytes nobody reads. The two
//! are told apart by who stopped: the answer is timed only while a read is
//! pending at the transport, that is while everything that has arrived has
//! been looked at. While reading is stopped a ping still goes out every
//! [`Config::ping_after`], and no answer is expected: over HTTP/1.1 to write
//! is then the one way to learn that the client has left. If it has closed or
//! reset the connection, a ping fails, the second at the latest, and the
//! socket's events close; if it has vanished without a word, the kernel gives
//! the connection up after its own time, on Linux about a quarter of an hour.
//! (Over HTTP/2 the driver sees all three: module
//! [`disconnect`](crate::disconnect).) When the handler has taken half of
//! what waited, reading starts again and the client has the whole of its time
//! anew. So no ping is due for a handler that is slow but steady, which makes
//! room more often than that: over HTTP/1.1 it learns of a departure when it
//! has worked its way through what the client sent before, or when it sends
//! something.
//!
//! # Limits and memory
//!
//! What a client can make a connection hold, whatever it sends: the unread
//! messages (64 KiB and the message that passes it), one message in progress
//! (twice what has arrived of it, at most `max_message`; see [`frame`]), one
//! chunk of the transport's, and 4 KiB of pongs. A message over
//! `max_message` is refused from the header that announces it. What the
//! server can make it hold: [`OUTBOX_MAX`] messages and, assembled from
//! others before them, one chunk of 16 KiB, or five after a burst. Queues,
//! buffers and the message in progress are let go when empty, so an idle
//! connection holds its state and a timer, under 2 KiB.
//!
//! **The outgoing queue.** 256 messages may wait. [`Socket::send`] offers
//! them to the transport itself before it counts one too many, so a turn's
//! commit may send thousands to a client that reads, though the connection
//! has no chance to run in between; what bounds it then is what the kernel
//! and the driver take at once, and 64 KiB more, which wait here assembled:
//! over HTTP/1.1 what fits in the socket's send buffer, over HTTP/2, whose
//! frames another task writes, the driver's `send_buffer` (64 KiB). A longer
//! burst ends with 1013 although the client reads, unless the sender lets
//! the thread's other tasks run meanwhile.
//!
//! **Allocation.** Each message received is one allocation of its size (more
//! while a long one grows). Sending small messages allocates nothing in the
//! steady state: they are joined, up to 16 KiB, in a write buffer that is
//! used again; a chunk over 1 KiB takes one of its own. Payloads are copied
//! into it, once for each recipient.
//!
//! # Rejected
//!
//! - **One object that the handler polls**, reads and writes included: the
//!   connection would stand still for as long as a message turn does.
//! - **A future that drives the handler**, as `Connection::run(handler)`: the
//!   web runtime runs a turn after `each` returns, and code after the
//!   connection has closed, and would have to turn itself inside out.
//! - **Channels between two tasks** instead of shared state: a second queue
//!   whose length the bound of 256 could not see, and wakers for each side
//!   anyway.
//! - **A `send` that waits for room.** The rule is a bound and a close, not
//!   back-pressure: a turn's messages are released by its commit, when it can
//!   no longer wait or fail.
//! - **One frame for a message of any length.** The connection could not
//!   answer a ping before a long message had gone to a slow client, nor
//!   close. Messages over 16 KiB go out in fragments of that size.
//! - **Handing long payloads to the transport uncopied**: each fragment would
//!   take a second write for its header.
//! - **Handing the transport all it has room for**, as its `send_buffer`
//!   allows: 64 KiB would then have to be taken before the client is seen to
//!   take any of it, a pong or a Close would wait behind them, and nothing
//!   would be gained, for the transport writes no faster.
//! - **A stream of fragments for long messages received**: a turn decodes a
//!   whole message (§16.4(3)), and `max_message` bounds it.
//! - **Counting what is written as traffic**: a topic that speaks every ten
//!   seconds would keep a dead client for as long as TCP does.
//! - **Matching a pong's payload to its ping**: the only thing gained is
//!   ignoring an unsolicited pong, which shows life just as well.
//! - **Small slices from the first wait on, until everything is taken**: the
//!   client that turns slow would have less under way, but one that reads as
//!   fast as it can would pay for it at every full buffer.
//! - **Extensions**, compression among them: none is negotiated, and a
//!   reserved bit is a breach.

use std::time::Duration;

use crate::api::{Events, Upgraded};

mod close;
mod conn;
pub mod frame;
mod message;
mod socket;

pub use close::{
    Close, CloseCause, CloseCode, CloseError, ClosePayload, End, EndCause, REASON_MAX,
};
pub use conn::{Connection, Finished};
pub use message::{Message, Text};
pub use socket::{MESSAGE_COST, OUTBOX_MAX, SendError, Socket, UNREAD_MAX};

/// What a connection is opened with.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Config {
    /// Largest message received, in bytes, its fragments counted together:
    /// the route's `max_body` (§16.4(11)).
    pub max_message: usize,
    /// How long the client may be silent before it is sent a ping (§16.4(12)):
    /// 30 seconds. Less than a millisecond counts as one.
    pub ping_after: Duration,
    /// How long it then has to answer (§16.4(12)): 30 seconds.
    pub pong_within: Duration,
    /// How long the closing handshake may stand still: 10 seconds.
    pub close_within: Duration,
}

impl Config {
    /// The periods of §16.4(12) and messages of at most `max_message` bytes.
    pub const fn new(max_message: usize) -> Config {
        Config {
            max_message,
            ping_after: Duration::from_secs(30),
            pong_within: Duration::from_secs(30),
            close_within: Duration::from_secs(10),
        }
    }
}

/// Opens a WebSocket connection on an upgraded stream: the handler's half,
/// and the half that does the work, to be polled beside it until it
/// completes (see the module's documentation).
///
/// `io` is what the exchange's [`PendingUpgrade`](crate::api::PendingUpgrade)
/// gave, and `events` a clone of the same exchange's events, the
/// [`Request`](crate::api::Request)'s.
///
/// # Panics
///
/// Outside a tokio runtime with its clock enabled.
pub fn open(io: Upgraded, events: Events, config: Config) -> (Socket, Connection) {
    let inner = socket::Inner::new(conn::Wire::new(io, events, config));
    (Socket::new(inner.clone()), Connection::new(inner))
}
