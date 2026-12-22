//! A bounded pipe from a producer to a streamed response.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::mem;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use bytes::Bytes;

use crate::api::{ChunkStream, Events, Signals, StreamError};

/// What a chunk is charged on top of its length: its entry in the queue and
/// the allocation behind it.
const CHUNK_COST: usize = 64;

fn cost(chunk: &Bytes) -> usize {
    chunk.len().saturating_add(CHUNK_COST)
}

/// How the writing side ended.
enum End {
    /// The writer is alive.
    Open,
    /// The writer finished: the stream ends after what is queued.
    Finished,
    /// The writer failed, or was dropped without finishing.
    Failed(StreamError),
    /// The reader has been told of the end.
    Told,
}

struct State {
    queue: VecDeque<Bytes>,
    /// The sum of [`cost`] over the queue.
    held: usize,
    bound: usize,
    end: End,
    /// The reader asked for a chunk, found none, and has not been given one
    /// since.
    wanted: bool,
    /// The reader's waker, while it waits.
    reader: Option<Waker>,
    /// The writer's waker, while it waits for room.
    writer: Option<Waker>,
}

impl State {
    fn has_room(&self, chunk: &Bytes) -> bool {
        if self.queue.is_empty() {
            // With no bound to fill, only a waiting reader makes room. With
            // one, a chunk of any size may enter an empty pipe, or a chunk
            // larger than the bound could never pass.
            self.bound > 0 || self.wanted
        } else {
            self.held.saturating_add(cost(chunk)) <= self.bound
        }
    }
}

/// A pipe that holds at most `bound` bytes between a producer and the
/// response it feeds.
///
/// The [`PipeReader`] is the response's body
/// ([`BodyStream::new`](crate::api::BodyStream::new)); the driver polls it
/// only when the client's connection can take more. The [`PipeWriter`] is the
/// producer's: [`send`](PipeWriter::send) waits while the pipe is full, so the
/// producer stops when the client reads no more, with at most `bound` bytes
/// held for it.
///
/// Each chunk is charged its length and 64 bytes. A chunk that is larger than
/// the whole bound passes when the pipe is empty; then the pipe holds that
/// one chunk. A chunk keeps the buffer it is a slice of, whatever its length:
/// a producer that sends slices of large buffers holds those buffers.
///
/// With a `bound` of 0 there is no buffer at all: a chunk is taken only while
/// the reader waits for one, so `send` completes when the client is ready for
/// the item (§16.2(3)).
///
/// Both halves belong to one worker thread.
///
/// ```
/// use bytes::Bytes;
/// use ryo_http::api::{BodyStream, ResponseBody};
/// use ryo_http::body::pipe;
///
/// let (mut writer, reader) = pipe(64 * 1024);
/// let body = ResponseBody::Stream(BodyStream::new(reader));
/// let producer = async move {
///     for line in ["one\n", "two\n"] {
///         if writer.send(Bytes::from_static(line.as_bytes())).await.is_err() {
///             return; // The client has gone.
///         }
///     }
///     writer.finish();
/// };
/// # drop((body, producer));
/// ```
pub fn pipe(bound: usize) -> (PipeWriter, PipeReader) {
    let state = Rc::new(RefCell::new(State {
        queue: VecDeque::new(),
        held: 0,
        bound,
        end: End::Open,
        wanted: false,
        reader: None,
        writer: None,
    }));
    let (signals, events) = Signals::new();
    let writer = PipeWriter {
        state: state.clone(),
        events,
    };
    let reader = PipeReader { state, signals };
    (writer, reader)
}

/// The producer's end of a [`pipe`].
///
/// A producer ends the stream with [`finish`](PipeWriter::finish) or
/// [`fail`](PipeWriter::fail). A writer that is dropped without either (its
/// task was cancelled, or it panicked) fails the stream: the response
/// breaks off (§16.3(4)), and no client takes a part of it for the whole.
pub struct PipeWriter {
    state: Rc<RefCell<State>>,
    events: Events,
}

impl PipeWriter {
    /// Waits for room, then puts `chunk` into the pipe. An empty chunk
    /// completes at once and is not sent.
    ///
    /// Fails with [`ReaderGone`], which gives the chunk back, once the
    /// response has been dropped. The chunk enters the pipe only when the
    /// future completes: dropping it earlier sends nothing.
    pub fn send(&mut self, chunk: Bytes) -> SendChunk<'_> {
        SendChunk {
            writer: self,
            chunk: Some(chunk),
        }
    }

    /// Ends the stream after the chunks already sent.
    pub fn finish(self) {
        self.end(End::Finished);
    }

    /// Fails the stream after the chunks already sent: the response ends
    /// abruptly.
    pub fn fail(self, error: StreamError) {
        self.end(End::Failed(error));
    }

    /// Whether the reader is gone: the client left, or the response ended
    /// some other way.
    pub fn is_closed(&self) -> bool {
        self.events.is_closed()
    }

    /// The reader's departure as events, which close when it is dropped. A
    /// handle for whoever cancels the producer while it waits for something
    /// other than the pipe (§16.1(4)).
    pub fn events(&self) -> Events {
        self.events.clone()
    }

    fn end(&self, end: End) {
        let reader = {
            let mut state = self.state.borrow_mut();
            if !matches!(state.end, End::Open) {
                return;
            }
            state.end = end;
            state.reader.take()
        };
        if let Some(reader) = reader {
            reader.wake();
        }
    }
}

impl Drop for PipeWriter {
    fn drop(&mut self) {
        self.end(End::Failed(StreamError::new(
            "the producer stopped before it finished the stream",
        )));
    }
}

impl fmt::Debug for PipeWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.state.borrow();
        f.debug_struct("PipeWriter")
            .field("bound", &state.bound)
            .field("held", &state.held)
            .field("closed", &self.is_closed())
            .finish()
    }
}

/// The reader of a [`pipe`] is gone, and the chunk that was not sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReaderGone(
    /// The chunk that could not be sent.
    pub Bytes,
);

impl fmt::Display for ReaderGone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the reader of the stream is gone")
    }
}

impl std::error::Error for ReaderGone {}

/// The future of [`PipeWriter::send`].
#[must_use = "futures do nothing unless polled"]
pub struct SendChunk<'a> {
    writer: &'a mut PipeWriter,
    /// Taken when the future completes.
    chunk: Option<Bytes>,
}

impl Future for SendChunk<'_> {
    type Output = Result<(), ReaderGone>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        let Some(chunk) = this.chunk.take() else {
            return Poll::Ready(Ok(()));
        };
        if this.writer.is_closed() {
            return Poll::Ready(Err(ReaderGone(chunk)));
        }
        if chunk.is_empty() {
            return Poll::Ready(Ok(()));
        }
        let mut state = this.writer.state.borrow_mut();
        if !state.has_room(&chunk) {
            let old = state.writer.replace(cx.waker().clone());
            drop(state);
            drop(old);
            this.chunk = Some(chunk);
            return Poll::Pending;
        }
        state.held = state.held.saturating_add(cost(&chunk));
        state.queue.push_back(chunk);
        state.wanted = false;
        let reader = state.reader.take();
        // Wake only once the state is free: the reader may run at once.
        drop(state);
        if let Some(reader) = reader {
            reader.wake();
        }
        Poll::Ready(Ok(()))
    }
}

impl fmt::Debug for SendChunk<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SendChunk")
            .field("writer", &self.writer)
            .field("len", &self.chunk.as_ref().map(Bytes::len))
            .finish()
    }
}

/// The response's end of a [`pipe`]: a [`ChunkStream`] of the chunks sent, in
/// order and as sent.
///
/// Dropping it releases what the pipe holds, fails the send in progress, and
/// closes [`PipeWriter::events`].
pub struct PipeReader {
    state: Rc<RefCell<State>>,
    signals: Signals,
}

impl ChunkStream for PipeReader {
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        let mut state = self.state.borrow_mut();
        if let Some(chunk) = state.queue.pop_front() {
            state.held -= cost(&chunk);
            let writer = state.writer.take();
            drop(state);
            if let Some(writer) = writer {
                writer.wake();
            }
            return Poll::Ready(Some(Ok(chunk)));
        }
        if !matches!(state.end, End::Open) {
            return match mem::replace(&mut state.end, End::Told) {
                End::Failed(error) => Poll::Ready(Some(Err(error))),
                End::Open | End::Finished | End::Told => Poll::Ready(None),
            };
        }
        state.wanted = true;
        let old = state.reader.replace(cx.waker().clone());
        // Without a bound, the reader's wait is the room the writer waits for.
        let writer = if state.bound == 0 {
            state.writer.take()
        } else {
            None
        };
        drop(state);
        drop(old);
        if let Some(writer) = writer {
            writer.wake();
        }
        Poll::Pending
    }
}

impl Drop for PipeReader {
    fn drop(&mut self) {
        let (queue, reader, writer) = {
            let mut state = self.state.borrow_mut();
            state.held = 0;
            state.wanted = false;
            (
                mem::take(&mut state.queue),
                state.reader.take(),
                state.writer.take(),
            )
        };
        // Close before waking, so the writer finds the reader gone.
        self.signals.close();
        drop(queue);
        drop(reader);
        if let Some(writer) = writer {
            writer.wake();
        }
    }
}

impl fmt::Debug for PipeReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.state.borrow();
        f.debug_struct("PipeReader")
            .field("bound", &state.bound)
            .field("held", &state.held)
            .field("chunks", &state.queue.len())
            .finish()
    }
}
