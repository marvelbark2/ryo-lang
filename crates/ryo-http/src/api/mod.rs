//! The transport interface (T-HT-01, a frozen contract): what a request
//! head, a body, a response and a connection event are, and who owns each
//! buffer. The design note, with the alternatives rejected, is the crate's
//! root documentation; this page walks two requests through it, buffer by
//! buffer, as the plan's review requires.
//!
//! # Walk-through 1: a 1 GiB upload to a streaming route
//!
//! ```ryo
//! post "/files" (data: stream<bytes>) with { transaction: false, max_body: 2gb } { … }
//! ```
//!
//! The client sends `Content-Length: 1073741824`, over HTTP/1.1 or HTTP/2.
//!
//! 1. **Head.** The kernel copies the request's first bytes into the
//!    driver's read buffer: copy 1, the one copy no server avoids. The driver
//!    parses the head in place. hyper keeps each header value as a slice of
//!    that buffer and copies only names it does not know; an offset-recording
//!    parser copies nothing. The driver builds a [`RequestHead`] whose
//!    [`Headers`] are pointer-and-length pairs into those buffers (on the
//!    stack, or one small vector), applies the proxy rules
//!    ([`resolve_client`]), and creates [`Body::from_source`] with declared
//!    length 1 GiB. No body byte has been read yet.
//! 2. **Admit** (step 3 of §12.5). The web runtime matches the route on the
//!    borrowed path and calls [`Body::limit`] with 2 GiB. Had the limit been
//!    1 MiB, `limit` would fail at once with [`BodyError::TooLarge`] and drop
//!    the source; no `100 Continue` is sent, no body byte is read, and the
//!    driver closes the HTTP/1.1 connection after the 413 (more than
//!    `unread_drain` is unread) or resets the HTTP/2 stream.
//! 3. **Chunks.** The handler's `for chunk in data` polls
//!    [`Body::poll_chunk`]. The driver reads more only when polled. In
//!    HTTP/1.1, hyper reads into its buffer (8 KiB growing to at most its
//!    configured maximum) and hands out the filled part as [`bytes::Bytes`],
//!    a counted slice of that buffer, without copying; once the chunk is
//!    dropped, the buffer is reused. In HTTP/2, a DATA frame's payload is a
//!    slice of the connection's read buffer; the driver returns its window
//!    as the handler takes each chunk, so the client is never more than
//!    `stream_window` (256 KiB) ahead. [`Body`] checks the running total
//!    against the declared length and the limit, and passes the chunk on
//!    unchanged: the handler holds the same allocation the kernel filled.
//!    After the last declared byte, the loop's next read asks the driver for
//!    the end: hyper answers from its count, an HTTP/2 driver at
//!    `END_STREAM`, and DATA beyond the length is [`BodyError::Malformed`].
//! 4. **Into the program.** The runtime turns each chunk into a `bytes`
//!    value. Whether that wraps the `Bytes` or copies it into the turn's
//!    region is the runtime's choice (T-RT-01, D5), not this interface's: at
//!    most copy 2, one 64 KiB chunk at a time. `u.save` or a file write then
//!    writes from that memory.
//! 5. **Memory.** At any moment the process holds one read buffer (or one
//!    stream window) and the chunk in flight: well under the 64 MiB that
//!    T-HT-04 must prove, whatever the upload's size.
//! 6. **Retry.** None: a streaming route says `transaction: false`
//!    (§12.4(8)). A buffered route keeps its body for §19.3(3) as one contiguous
//!    buffer ([`Kept`](crate::body::Kept)), which its decoder reads and each
//!    run shares: a body that arrived as one chunk is that chunk, and the
//!    chunks of a longer one are copied into the buffer once, as they arrive
//!    (T-HT-04).
//!
//! # Walk-through 2: a 10-byte JSON response
//!
//! ```ryo
//! get "/n" with { public: true } { { id: 123 } }
//! ```
//!
//! The body is `{"id":123}`, 10 bytes, over HTTP/1.1.
//!
//! 1. **Request.** As in walk-through 1, step 1: one copy from the kernel,
//!    the head borrowed in place, [`Body::empty`] (no allocation).
//! 2. **Encode** (step 9 of §12.5). The JSON encoder writes the 10 bytes into
//!    a `BytesMut` it allocates for the response. That is production, not a
//!    copy, and the only allocation of the response's bytes. The runtime may
//!    write the `x-ryo-request-id` value into the same buffer and split it
//!    off, so that the dynamic header shares the allocation.
//! 3. **Head.** [`HeaderList`] keeps eight fields inline: `content-type`,
//!    `x-ryo-request-id`, `x-content-type-options` and `cache-control`
//!    (§13.4, §13.7) fit with room to spare. Constant names and values are
//!    `HeaderName::from_static` and `HeaderValue::from_static`: no
//!    allocation. [`Response::full`] takes the body as [`ResponseBody::Full`]
//!    and checks status against body.
//! 4. **Return.** `serve`'s future completes with the response; the head's
//!    borrow ends here, before anything is written.
//! 5. **Write** (step 13). What the contract expects of the HTTP/1.1
//!    driver (T-HT-03 implements and measures it): serialise the status
//!    line, the fields and the `content-length: 10` derived from the body
//!    into the connection's write buffer, copy the 10 body bytes after them
//!    (copy 2: cheaper than a second iovec for a small body; a large body is
//!    written from its own allocation with a vectored write), and make one
//!    `write` system call (copy 3, into the kernel). An HTTP/2 driver encodes
//!    the head with HPACK into its buffer and queues the body as a DATA frame
//!    from the same `Bytes`.
//! 6. **Report.** The driver calls [`SendNotice::complete`]; if the handler
//!    asked with [`Response::watch_send`], its future completes and
//!    `after_response` may run.
//!
//! Allocations for the whole exchange, beyond the driver's per-connection
//! buffers:
//!
//! - always, by this interface: the encoder's buffer (step 2), and the
//!   shared state of the exchange's events ([`Signals::new`], one small
//!   `Rc`);
//! - when the program has an `after_response` block: the delivery report's
//!   shared cell ([`Response::watch_send`], one small `Rc`);
//! - by the driver, depending on how it is built: a driver over hyper builds
//!   the [`HeaderField`] array for [`Headers::from_fields`] from hyper's
//!   map (one allocation, unless it keeps a per-connection array), and an
//!   executor that boxes each `serve` future allocates it. A hand-written
//!   HTTP/1.1 parser records offsets into a per-connection index
//!   ([`Headers::from_packed`]) and allocates neither.
//!
//! So two allocations for this exchange, three with `after_response`, plus
//! what the driver's design adds. Copies of body bytes in user space: one, of
//! 10 bytes, by the driver. The in-memory transport's test
//! `a_ten_byte_json_body_reaches_the_driver_without_a_copy` checks the part
//! this interface owns: the driver receives the encoder's allocation itself.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod body;
mod events;
mod fields;
mod handler;
mod head;
mod limits;
pub mod memory;
mod oneshot;
mod proxy;
mod response;
mod upgrade;

pub use body::{Body, BodyError, BodySource, NextChunk};
pub use events::{Closed, Events, Shutdown, Signals};
pub use fields::{HeaderError, HeaderList, HeaderName, HeaderValue, Status};
pub use handler::{Handler, Refusal, RefusalCause, Request};
pub use head::{
    Client, ConnectionInfo, GetAll, HeadError, HeadParts, HeaderField, HeaderIter, Headers, Method,
    OwnedRequestHead, PackedField, RequestHead, Scheme, Version,
};
pub use limits::{ConnectionLimits, LimitsError};
pub use proxy::{ForwardingError, IpRange, IpRangeError, TrustedProxies, resolve_client};
pub use response::{
    BodyStream, ChunkStream, FileRange, NextStreamChunk, Response, ResponseBody, ResponseError,
    ResponseHead, SendFailure, SendNotice, SendOutcome, Sending, StreamError, Vectored,
};
pub use upgrade::{
    PendingUpgrade, Upgrade, UpgradeAccepted, UpgradeError, UpgradeOffer, UpgradeProtocol,
    Upgraded, UpgradedIo,
};
