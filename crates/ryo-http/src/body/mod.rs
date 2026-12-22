//! Bodies above the transport interface (T-HT-04): what the web runtime does
//! with a request's [`Body`] once the route is known, and a bounded pipe from
//! a producer to a streamed response.
//!
//! [`crate::api`] already gives a request body its declared length, its limit,
//! its back-pressure and its sticky failure ([`Body`]), and a response its
//! forms ([`ResponseBody`](crate::api::ResponseBody)). This module adds what
//! sits between those and a route:
//!
//! | Step | Type |
//! |---|---|
//! | A body meets the route's `max_body` (step 3 of §12.5) | [`Incoming::admit`] |
//! | A decoder, or a retry (§19.3(3)), needs the whole body | [`Incoming::collect`], which gives a [`Kept`] |
//! | A handler reads the body as it arrives (§12.4(8)) | [`Incoming::stream`], an [`IncomingStream`] |
//! | A parser that reads chunks (multipart, §15.5) | [`Incoming::into_body`] while it arrives, [`Kept::to_body`] for each run over a kept body |
//! | A producer task feeds a response (§16.2) | [`pipe()`] |
//!
//! # A request, step by step
//!
//! ```
//! use ryo_http::api::{Body, BodyError};
//! use ryo_http::body::Incoming;
//!
//! async fn record_route(body: Body, max_body: u64) -> Result<usize, BodyError> {
//!     // Step 3: a declared length over the limit fails here, unread.
//!     let incoming = Incoming::admit(body, max_body)?;
//!     // Guards and middleware run now; a refusal drops `incoming`, and the
//!     // driver never reads the body.
//!     let kept = incoming.collect().await?;
//!     // Every run of the turn decodes the same bytes.
//!     Ok(kept.bytes().len())
//! }
//! # let waker = std::task::Waker::noop();
//! # let mut cx = std::task::Context::from_waker(waker);
//! # let body = Body::full(bytes::Bytes::from_static(b"{}"));
//! # let run = std::pin::pin!(record_route(body, 1024)).poll(&mut cx);
//! # assert_eq!(run, std::task::Poll::Ready(Ok(2)));
//! ```
//!
//! # Memory
//!
//! Nothing here reserves memory from a length the client declares; every
//! buffer grows with the bytes that arrived.
//!
//! - **Collecting.** A body that arrives as one chunk is kept as that chunk,
//!   without a copy. From the second chunk on, each chunk is copied once into
//!   one buffer and released, so a body sent a byte at a time does not hold a
//!   driver's read buffer for every byte. The buffer's capacity is never more
//!   than twice the bytes received. While it moves to a larger one, both and
//!   the chunk in hand are held, together less than three and a half times
//!   the bytes received; a finished body takes its own length.
//! - **A body kept as one chunk** keeps the buffer that chunk is a slice of.
//!   With either driver that is a read buffer of the connection, not the
//!   chunk's own bytes: a body of 10 bytes was measured to hold 8 KiB, and
//!   16 KiB behind a long head.
//! - **Streaming** holds one chunk at a time, the reader's.
//! - **A pipe** holds its bound, or one chunk when a chunk is larger than the
//!   bound. Each chunk is charged 64 bytes on top of its length, so many tiny
//!   chunks stay inside the bound as well.
//!
//! # One turn of the worker
//!
//! A worker thread serves many connections. Collecting gives the thread back
//! after the chunk that brings the work to 256 KiB, so a fast client cannot
//! hold it for the length of its upload. Each chunk counts for 256 bytes more
//! than it has, because taking one costs time whatever its length: a body in
//! chunks of one byte gives the thread back after about a thousand of them.
//! The work goes on once the runtime has gone round its other tasks and its
//! sockets. Being polled again before that is not enough: the HTTP/2 driver
//! runs a connection and its streams as one task, which wakes itself while it
//! writes.
//!
//! # Decisions, and the alternatives rejected
//!
//! 1. **[`Incoming`] as a type of its own**, not a free function that takes
//!    the body and the limit wherever one is needed. The limit is checked at
//!    step 3, the body is read at step 7 or 8, and other work runs between
//!    them; a value that only [`Incoming::admit`] makes cannot reach the
//!    reading part without its limit. Collecting, streaming and handing over
//!    each consume it, so a body half read as a stream cannot be collected
//!    as if it were whole.
//! 2. **One contiguous buffer**, not the list of chunks as they came. The
//!    decoders read a slice, a program reads the whole body as one value
//!    (§12.7(4)), and a retry reads it again; a list would be joined by each
//!    of them. A list also keeps every chunk's own buffer alive, which for a
//!    client that sends a byte at a time is thousands of times the body.
//! 3. **Growing by doubling**, not reserving the declared length. A declared
//!    length costs a client nothing to send. It is used only to stop the last
//!    doubling early, once at least half of it has arrived.
//! 4. **A pipe that charges for chunks**, not one that counts them (a count
//!    says nothing about bytes) and not one that joins small chunks (it would
//!    copy, and hold an item back to wait for the next one).
//! 5. **`tokio::sync::mpsc` for the pipe** was rejected: it counts messages,
//!    pays atomics for a channel that never leaves its thread, cannot make
//!    a sender wait for the reader itself (the rendezvous of §16.2(3)), and
//!    cannot tell a producer that finished from one that was dropped.
//!
//! Allocations: none for a body of one chunk; for others, one buffer that
//! grows. Giving the thread back makes a small one the first time, after
//! 256 KiB. A pipe makes two when it is created and one queue that grows to
//! its deepest use; sending a chunk moves it.

mod collect;
mod incoming;
mod pipe;
mod turn;

pub use collect::{Collect, Kept};
pub use incoming::{Incoming, IncomingStream, NextIncoming};
pub use pipe::{PipeReader, PipeWriter, ReaderGone, SendChunk, pipe};
pub(crate) use turn::Turn;

#[cfg(doc)]
use crate::api::Body;
