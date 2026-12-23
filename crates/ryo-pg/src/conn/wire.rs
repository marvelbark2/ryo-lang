//! Framing: the message boundaries of the protocol, both ways, over a
//! [`Channel`].
//!
//! Reading and writing go on together. A server that is sending a long
//! result does not read; if the client only wrote while it had something to
//! write, a flight whose second statement has a large parameter could wait
//! for the server to read while the server waits for the client. So
//! whenever a message is awaited, what has arrived is read, then what is left
//! to write is offered to the socket, and whether or not it was taken the
//! reading goes on. A server that never pauses is read for a while only
//! before the writing begins.
//!
//! Reading comes first because of what a server can say unasked. An error
//! that was there before a flight left is no answer to it, and a session that
//! has ended is not worth writing to.
//!
//! All progress is kept in [`Wire`], none in a future: a future that awaits
//! a message can be dropped and another one started without losing a byte.

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::io;
use std::pin::{Pin, pin};
use std::task::{Context, Poll, ready};

use bytes::{Buf, BytesMut};
use tokio::io::{AsyncReadExt, AsyncWrite};

use super::channel::{Channel, Traffic};
use crate::api::MAX_MESSAGE_LEN;

/// The room made in the read buffer before a read. The buffer doubles as
/// bytes arrive; the length a message announces never sizes it.
const READ_ROOM: usize = 8 * 1024;

/// How much of what comes while there is something to write is still read
/// before that is written. It is more than TLS takes from a socket at once and
/// holds: when so much was read, all the text from before it was, too.
const PATIENCE: u64 = 64 * 1024;

/// A buffer that grew past this is given back once it is empty or nearly so,
/// so that one large result does not stay with a pooled connection for good.
const KEEP: usize = 256 * 1024;

/// The longest message of a kind that is always short, and of any kind
/// before the session is open. (libpq uses the same number to tell that it
/// lost its place in the stream.)
pub(super) const SHORT_MESSAGE_LEN: usize = 30_000;

/// Why no further message can be had.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum WireError {
    /// The end of the stream, between messages or inside one.
    Closed {
        inside_message: bool,
    },
    Io(Box<str>),
    /// The server broke the protocol.
    Violation(Box<str>),
}

impl WireError {
    pub(super) fn violation(what: impl Into<Box<str>>) -> WireError {
        WireError::Violation(what.into())
    }
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WireError::Closed {
                inside_message: false,
            } => f.write_str("the server closed the connection"),
            WireError::Closed {
                inside_message: true,
            } => f.write_str("the server closed the connection in the middle of a message"),
            WireError::Io(reason) => f.write_str(reason),
            WireError::Violation(what) => write!(f, "protocol violation: {what}"),
        }
    }
}

/// How far the writing was when a flight was queued, so that it can be told
/// later whether any of it reached the socket.
#[derive(Clone, Copy, Debug)]
pub(super) struct Mark {
    /// The most bytes the socket can have taken by then.
    reach: u64,
    /// Bytes waiting in the buffer before the flight's first.
    ahead: u64,
}

/// A flight or a request whose `ReadyForQuery` was not read yet. Its answers
/// come after its bytes have left; to tell, places in what is written and in
/// what is read are counted in bytes of the protocol, from the first.
#[derive(Debug)]
struct Asked {
    /// The places of its first byte and of the last of its `Sync`.
    first: u64,
    last: u64,
    /// How much had been read when each had left.
    first_left: Option<u64>,
    last_left: Option<u64>,
}

pub(super) struct Wire {
    /// `None` once closed.
    channel: Option<Channel>,
    /// The counts of a channel that was closed, and its reach.
    past: (Traffic, u64),
    read: BytesMut,
    write: BytesMut,
    /// What was asked and not answered to its end, the oldest first.
    asked: VecDeque<Asked>,
    /// How many of those, from the oldest, have left whole.
    left: usize,
    /// The channel's count of bytes that left when the wire began.
    before: u64,
    /// Bytes handed to the channel, and bytes had from it.
    written: u64,
    received: u64,
    /// The length of the message handed out last, still at the front of
    /// `read`; dropped when the next one is asked for.
    taken: usize,
    /// The stream may hold bytes it accepted and has not passed on.
    unflushed: bool,
    /// While what the server has sent holds up the writing: how many bytes the
    /// socket will have given when it no longer does.
    hold: Option<u64>,
    /// Writing failed; reading goes on as far as bytes are at hand.
    write_error: Option<Box<str>>,
    /// Every message is held to [`SHORT_MESSAGE_LEN`].
    all_short: bool,
}

impl Wire {
    /// A wire over `channel` for the startup exchange.
    pub(super) fn new(channel: Channel) -> Wire {
        Wire {
            asked: VecDeque::new(),
            left: 0,
            before: channel.text_out(),
            written: 0,
            received: 0,
            channel: Some(channel),
            past: (Traffic::default(), 0),
            read: BytesMut::new(),
            write: BytesMut::new(),
            taken: 0,
            unflushed: false,
            hold: None,
            write_error: None,
            all_short: true,
        }
    }

    /// The session is open: rows and other long messages may come.
    pub(super) fn session_open(&mut self) {
        self.all_short = false;
    }

    pub(super) fn is_protected(&self) -> bool {
        self.channel.as_ref().is_some_and(Channel::is_protected)
    }

    pub(super) fn is_tls(&self) -> bool {
        self.channel.as_ref().is_some_and(Channel::is_tls)
    }

    pub(super) fn traffic(&self) -> Traffic {
        self.channel.as_ref().map_or(self.past.0, Channel::traffic)
    }

    /// See [`Channel::reach`].
    fn reach(&self) -> u64 {
        self.channel.as_ref().map_or(self.past.1, Channel::reach)
    }

    /// Closes the socket at once.
    pub(super) fn close(&mut self) {
        self.past = (self.traffic(), self.reach());
        self.channel = None;
        self.read = BytesMut::new();
        self.write = BytesMut::new();
        self.taken = 0;
    }

    /// The write buffer, to append frontend messages to. They leave with the
    /// next [`Wire::poll_message`] or [`Wire::poll_send`].
    pub(super) fn out(&mut self) -> &mut BytesMut {
        &mut self.write
    }

    /// The place of the next byte appended to [`Wire::out`].
    pub(super) fn end(&self) -> u64 {
        self.written + self.write.len() as u64
    }

    /// Notes that what was appended since the place `first` ends with a
    /// `Sync` and will be answered.
    pub(super) fn ask(&mut self, first: u64) {
        self.asked.push_back(Asked {
            first,
            last: self.end().saturating_sub(1),
            first_left: None,
            last_left: None,
        });
    }

    /// How many answers with a `ReadyForQuery` are still to come.
    pub(super) fn asked(&self) -> usize {
        self.asked.len()
    }

    /// Whether the message at the front can be an answer: the first byte of
    /// what is answered next had left before the message was read.
    pub(super) fn can_answer(&self) -> bool {
        self.came_after(|asked| asked.first_left)
    }

    /// Whether the message at the front can be the end of an answer: the
    /// `Sync` had left before it was read.
    pub(super) fn can_end_answer(&self) -> bool {
        self.came_after(|asked| asked.last_left)
    }

    fn came_after(&self, left: impl Fn(&Asked) -> Option<u64>) -> bool {
        let start = self.received - self.read.len() as u64;
        self.asked
            .front()
            .and_then(left)
            .is_some_and(|at| at <= start)
    }

    /// The message at the front ends what is answered now. A large answer
    /// does not stay with the connection.
    pub(super) fn answered(&mut self) {
        if self
            .asked
            .pop_front()
            .is_some_and(|a| a.last_left.is_some())
        {
            self.left -= 1;
        }
        give_back(&mut self.read);
    }

    /// Notes for what was asked how much of it has left by now. To be called
    /// after every write, before anything more is read.
    fn note_left(&mut self) {
        let Some(channel) = &self.channel else { return };
        let left = channel.text_out() - self.before;
        while let Some(asked) = self.asked.get_mut(self.left) {
            if left > asked.first {
                asked.first_left.get_or_insert(self.received);
            }
            if left <= asked.last {
                break;
            }
            asked.last_left = Some(self.received);
            self.left += 1;
        }
    }

    /// Where the next byte appended to [`Wire::out`] will be.
    pub(super) fn mark(&self) -> Mark {
        Mark {
            reach: self.reach(),
            ahead: self.write.len() as u64,
        }
    }

    /// Whether a byte appended after `mark` may have reached the socket.
    ///
    /// It never says no for a byte that did. It may say yes for one that did
    /// not: when a write failed on a system that then does not say what the
    /// socket took, and over TLS, where a byte of the text cannot leave before
    /// that many bytes of the encrypted stream, which only counts more.
    pub(super) fn reached(&self, mark: Mark) -> bool {
        self.reach() - mark.reach > mark.ahead
    }

    /// Writes as much as the socket takes. A failure is kept, and reported
    /// once everything the server sent has been read.
    pub(super) fn poll_send(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let outcome = self.poll_write_out(cx);
        self.note_left();
        outcome
    }

    fn poll_write_out(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let Some(channel) = self.channel.as_mut() else {
            return Poll::Ready(());
        };
        while self.write_error.is_none() && !self.write.is_empty() {
            match Pin::new(&mut *channel).poll_write(cx, &self.write) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Ok(0)) => {
                    self.write_error = Some("the socket takes no more bytes".into());
                }
                Poll::Ready(Ok(written)) => {
                    self.write.advance(written);
                    self.written += written as u64;
                    self.unflushed = true;
                }
                Poll::Ready(Err(error)) => self.write_error = Some(error.to_string().into()),
            }
        }
        give_back(&mut self.write);
        if self.write_error.is_none() && self.unflushed {
            match Pin::new(channel).poll_flush(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Ok(())) => self.unflushed = false,
                Poll::Ready(Err(error)) => self.write_error = Some(error.to_string().into()),
            }
        }
        Poll::Ready(())
    }

    /// Writes what is left and ends the stream (over TLS with its own
    /// goodbye). Failures no longer matter.
    pub(super) fn poll_end(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        ready!(self.poll_send(cx));
        match (self.channel.as_mut(), &self.write_error) {
            (Some(channel), None) => Pin::new(channel).poll_shutdown(cx).map(|_| ()),
            _ => Poll::Ready(()),
        }
    }

    /// Waits until a whole message is at the front of the buffer, writing
    /// what is left to write meanwhile. [`Wire::front`] then gives it.
    pub(super) fn poll_message(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), WireError>> {
        self.drop_taken();
        let mut to_write = !self.write.is_empty() || self.unflushed;
        loop {
            if let Some(len) = self.whole_message()? {
                self.taken = len;
                return Poll::Ready(Ok(()));
            }
            if to_write && self.may_write(cx) {
                // A failure is noted in `write_error`.
                if self.poll_send(cx).is_ready() {
                    self.hold = None;
                }
                to_write = false;
            }
            let before = self.traffic().bytes_in;
            match self.poll_read(cx) {
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(match self.write_error.take() {
                        Some(reason) => WireError::Io(reason),
                        None => WireError::Closed {
                            inside_message: !self.read.is_empty(),
                        },
                    }));
                }
                Poll::Ready(Ok(_)) => {}
                Poll::Ready(Err(error)) => {
                    return Poll::Ready(Err(WireError::Io(error.to_string().into())));
                }
                // TLS took something out of the socket that was no text, and
                // that may be all that held up the writing.
                Poll::Pending if self.traffic().bytes_in > before => {}
                // Nothing has come; or something that `look` saw and the
                // runtime has not noticed yet; or the task has used up its
                // turn. The waker is called in each case.
                Poll::Pending => {
                    // On a broken socket nothing is waited for but what it
                    // still holds.
                    if self.write_error.is_some() && self.look(cx).is_none() {
                        let reason = self.write_error.take().unwrap_or_default();
                        return Poll::Ready(Err(WireError::Io(reason)));
                    }
                    return Poll::Pending;
                }
            }
        }
    }

    /// Whether to write now: what the server has sent is read first, until
    /// nothing is there. But a server that never stops talking does not hold
    /// up the writing for ever: once all that was there at first was read, and
    /// [`PATIENCE`] more, everything is written whatever else has come. An
    /// error among that can then look like the answer.
    fn may_write(&mut self, cx: &mut Context<'_>) -> bool {
        let read = self.traffic().bytes_in;
        match self.look(cx) {
            None => true,
            Some(more) => read >= *self.hold.get_or_insert(read + more + PATIENCE),
        }
    }

    fn look(&self, cx: &mut Context<'_>) -> Option<u64> {
        self.channel.as_ref()?.look(cx)
    }

    /// The message [`Wire::poll_message`] announced: its type and its body.
    pub(super) fn front(&self) -> (u8, &[u8]) {
        match self.read.get(..self.taken) {
            Some([tag, _, _, _, _, body @ ..]) => (*tag, body),
            _ => (0, &[]),
        }
    }

    /// Forgets the message at the front, which was dealt with.
    fn drop_taken(&mut self) {
        self.read.advance(self.taken);
        self.taken = 0;
        if self.asked.is_empty() {
            give_back(&mut self.read);
        }
    }

    /// The length of the first message, if all of it is there. The header is
    /// checked as soon as it has arrived.
    fn whole_message(&self) -> Result<Option<usize>, WireError> {
        let Some((&tag, rest)) = self.read.split_first() else {
            return Ok(None);
        };
        let Some(limit) = length_limit(tag) else {
            return Err(WireError::violation(format!(
                "a message of unknown type {tag:#04x}"
            )));
        };
        let limit = if self.all_short {
            limit.min(SHORT_MESSAGE_LEN)
        } else {
            limit
        };
        let Some((len, _)) = rest.split_first_chunk::<4>() else {
            return Ok(None);
        };
        let len = i32::from_be_bytes(*len);
        match usize::try_from(len) {
            Ok(len) if (4..=limit).contains(&len) => Ok((self.read.len() > len).then_some(1 + len)),
            _ => Err(WireError::violation(format!(
                "a message of type `{}` that announces {len} bytes",
                char::from(tag)
            ))),
        }
    }

    fn poll_read(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<usize>> {
        let Some(channel) = self.channel.as_mut() else {
            return Poll::Ready(Ok(0));
        };
        self.read.reserve(READ_ROOM);
        // `read_buf` keeps no state of its own between polls.
        let read = ready!(pin!(channel.read_buf(&mut self.read)).poll(cx))?;
        self.received += read as u64;
        Poll::Ready(Ok(read))
    }
}

/// Gives back the memory of a buffer that has grown beyond [`KEEP`] and has
/// little left in it, which moves. Its `capacity` does not say how large it
/// is: that leaves out the room of what was consumed at the front.
fn give_back(buffer: &mut BytesMut) {
    let len = buffer.len();
    if len <= READ_ROOM && buffer.try_reclaim(KEEP + 1 - len) {
        *buffer = BytesMut::from(&buffer[..]);
    }
}

/// The longest message of type `tag` that is believed, counting the length
/// field; `None` for a type that the server does not send.
fn length_limit(tag: u8) -> Option<usize> {
    match tag {
        // DataRow, RowDescription, ErrorResponse, NoticeResponse,
        // NotificationResponse, ParameterDescription, ParameterStatus and
        // CopyData carry data of any size.
        b'D' | b'T' | b'E' | b'N' | b'A' | b't' | b'S' | b'd' => Some(MAX_MESSAGE_LEN),
        // Authentication, BackendKeyData, BindComplete, CloseComplete,
        // CommandComplete, CopyInResponse, CopyOutResponse, CopyBothResponse,
        // CopyDone, EmptyQueryResponse, NegotiateProtocolVersion, NoData,
        // ParseComplete, PortalSuspended, ReadyForQuery,
        // FunctionCallResponse.
        b'R' | b'K' | b'2' | b'3' | b'C' | b'G' | b'H' | b'W' | b'c' | b'I' | b'v' | b'n'
        | b'1' | b's' | b'Z' | b'V' => Some(SHORT_MESSAGE_LEN),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::future::poll_fn;
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    use super::super::auth::Session;
    use super::super::channel::{Counted, Peer};
    use super::super::session::Reported;
    use super::super::{Conn, Message};
    use super::*;
    use crate::api::Flight;

    async fn pair() -> (Wire, TcpStream) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (ours, theirs) = tokio::join!(TcpStream::connect(address), listener.accept());
        let channel = Channel::tcp(Counted::new(ours.unwrap()));
        let mut wire = Wire::new(channel);
        wire.session_open();
        (wire, theirs.unwrap().0)
    }

    fn header(tag: u8, len: usize) -> [u8; 5] {
        let [a, b, c, d] = u32::try_from(len).unwrap().to_be_bytes();
        [tag, a, b, c, d]
    }

    /// Memory follows what arrived. The length a server announces buys it
    /// nothing.
    #[tokio::test]
    async fn an_announced_length_reserves_no_memory() {
        let (mut wire, mut server) = pair().await;
        server
            .write_all(&header(b'D', MAX_MESSAGE_LEN))
            .await
            .unwrap();
        let mut sent = 5;
        for piece in [0, 1, 1_000, 100_000, 1_000_000] {
            let bytes = vec![0; piece];
            sent += piece;
            // Both at once: no system promises that its sockets hold a piece
            // that nobody reads.
            let writing = async { server.write_all(&bytes).await.unwrap() };
            let reading = async {
                while wire.read.len() < sent {
                    let next = poll_fn(|cx| wire.poll_message(cx));
                    let waited = tokio::time::timeout(Duration::from_millis(5), next).await;
                    assert!(waited.is_err(), "the message is not complete");
                }
            };
            tokio::join!(writing, reading);
            let held = wire.read.capacity();
            assert!(
                held <= 2 * (sent + READ_ROOM),
                "{held} bytes held for {sent}"
            );
        }
    }

    /// One large message does not stay with the connection.
    #[tokio::test]
    async fn a_large_buffer_is_given_back() {
        let (mut wire, mut server) = pair().await;
        let len = 4 * KEEP;
        let sending = tokio::spawn(async move {
            server.write_all(&header(b'D', 4 + len)).await.unwrap();
            server.write_all(&vec![7; len]).await.unwrap();
            server.write_all(&header(b'n', 4)).await.unwrap();
            server
        });
        poll_fn(|cx| wire.poll_message(cx)).await.unwrap();
        let (tag, body) = wire.front();
        assert_eq!((tag, body.len()), (b'D', len));
        assert!(body.iter().all(|byte| *byte == 7));
        poll_fn(|cx| wire.poll_message(cx)).await.unwrap();
        assert_eq!(wire.front(), (b'n', &[][..]));
        let _server = sending.await.unwrap();
        let next = poll_fn(|cx| wire.poll_message(cx));
        let waited = tokio::time::timeout(Duration::from_millis(5), next).await;
        assert!(waited.is_err());
        assert!(wire.read.capacity() <= KEEP, "{}", wire.read.capacity());
    }

    /// The same for a message that leaves almost no room behind it, and for
    /// what was written: neither shows in what the buffer says it can hold.
    #[tokio::test]
    async fn no_large_buffer_hides_what_it_holds() {
        for len in [2 * KEEP - 100, 4 * KEEP, 4 * KEEP - 100, 16 * KEEP - 9_000] {
            let (mut wire, mut server) = pair().await;
            let message = [&header(b'D', 4 + len)[..], &vec![7; len]].concat();
            wire.out().extend_from_slice(&message);
            let echo = tokio::spawn(async move {
                let mut message = vec![0; 5 + len];
                server.read_exact(&mut message).await.unwrap();
                server.write_all(&message).await.unwrap();
                server
            });
            poll_fn(|cx| wire.poll_message(cx)).await.unwrap();
            assert_eq!(wire.front().1.len(), len);
            assert!(!wire.write.try_reclaim(KEEP + 1), "{len} bytes written");
            wire.drop_taken();
            assert!(!wire.read.try_reclaim(KEEP + 1), "{len} bytes read");
            drop(echo.await.unwrap());
        }
    }

    /// Nor does it stay with a connection that nobody uses afterwards,
    /// whether a flight was answered or a request.
    #[tokio::test]
    async fn an_idle_connection_keeps_nothing_of_a_large_reply() {
        for is_flight in [true, false] {
            let (wire, mut server) = pair().await;
            let session = Session {
                key: None,
                reported: Reported::default(),
            };
            let mut conn = Conn::new(wire, Peer::Socket("test".into()), session);
            let len = 4 * KEEP;
            let answering = tokio::spawn(async move {
                // `ErrorResponse` with a long text, and `ReadyForQuery`, in
                // one piece.
                let fields = [&b"SERROR\0C22000\0M"[..], &vec![b'x'; len], b"\0\0"].concat();
                let mut both = [&header(b'E', 4 + fields.len())[..], &fields].concat();
                both.extend([b'Z', 0, 0, 0, 5, b'I']);
                server.read_exact(&mut [0; 5]).await.unwrap();
                server.write_all(&both).await.unwrap();
                server
            });
            if is_flight {
                let reply = conn.run(&Flight::new()).await;
                let failure = reply.failure().unwrap();
                assert_eq!(failure.error().message().len(), len);
            } else {
                conn.request(|_| Ok(())).unwrap();
                while !matches!(conn.message().await.unwrap(), Message::Ready(_)) {}
            }
            assert!(!conn.is_broken());
            assert!(!conn.wire.read.try_reclaim(KEEP + 1), "{is_flight}");
            drop(answering.await.unwrap());
        }
    }

    /// Whether a byte after a mark reached the socket, with other bytes
    /// ahead of it.
    #[tokio::test]
    async fn a_mark_tells_what_reached_the_socket() {
        let (mut wire, _server) = pair().await;
        let first = wire.mark();
        wire.out().extend_from_slice(b"ahead");
        let second = wire.mark();
        wire.out().extend_from_slice(b"after");
        assert!(!wire.reached(first) && !wire.reached(second));
        poll_fn(|cx| wire.poll_send(cx)).await;
        assert!(wire.reached(first) && wire.reached(second));
        let third = wire.mark();
        assert!(!wire.reached(third));
        wire.close();
        assert!(wire.reached(first) && !wire.reached(third));
    }
}
