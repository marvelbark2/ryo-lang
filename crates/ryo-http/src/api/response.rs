//! The response a handler gives back: a head, then a body that is bytes, a
//! vector of slices, a file range, a pull stream, or an accepted upgrade.
//!
//! The driver writes the head first, then pulls the body: it takes the next
//! chunk of a stream only when the connection can accept it (socket buffer,
//! HTTP/2 or HTTP/3 send window), so the client's pace sets the producer's
//! and no buffer grows without bound (§16.2(3)). The driver writes the framing
//! itself (`content-length`, `transfer-encoding`, `connection`) from the
//! body's kind; [`HeaderList`] refuses those names.

use std::fmt;
use std::fs::File;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;

use super::fields::{HeaderList, Status};
use super::oneshot;
use super::upgrade::UpgradeAccepted;

/// A response's status and header fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResponseHead {
    status: Status,
    headers: HeaderList,
}

impl ResponseHead {
    /// The status.
    pub fn status(&self) -> Status {
        self.status
    }

    /// The header fields (never a transport-owned one).
    pub fn headers(&self) -> &HeaderList {
        &self.headers
    }

    /// The header fields, to add the driver's own (`date`, for instance).
    pub fn headers_mut(&mut self) -> &mut HeaderList {
        &mut self.headers
    }
}

/// Contiguous slices written in order, with one vectored write where the
/// connection allows: planned markup, whose constant parts are shared slices
/// of the program image and whose holes are small encoded buffers (plan
/// ch. 4.4, D4).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Vectored {
    slices: Vec<Bytes>,
    len: u64,
}

impl Vectored {
    /// No slices.
    pub fn new() -> Vectored {
        Vectored::default()
    }

    /// Appends a slice; an empty one is skipped.
    pub fn push(&mut self, slice: Bytes) {
        if !slice.is_empty() {
            self.len += slice.len() as u64;
            self.slices.push(slice);
        }
    }

    /// The slices, none empty.
    pub fn slices(&self) -> &[Bytes] {
        &self.slices
    }

    /// Their total length.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether there are no bytes.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The slices, for a driver that writes them.
    pub fn into_slices(self) -> Vec<Bytes> {
        self.slices
    }
}

impl FromIterator<Bytes> for Vectored {
    fn from_iter<I: IntoIterator<Item = Bytes>>(iter: I) -> Vectored {
        let mut v = Vectored::new();
        for s in iter {
            v.push(s);
        }
        v
    }
}

/// A byte range of an open file. A driver may send it with `sendfile` on a
/// clear-text connection, or read it through its own buffers under TLS;
/// reading a file is blocking I/O, which the driver keeps off the worker's
/// executor.
#[derive(Debug)]
pub struct FileRange {
    file: File,
    offset: u64,
    len: u64,
}

impl FileRange {
    /// `len` bytes from `offset`. Fails if the file is shorter than that now;
    /// a file that shrinks later ends the response as
    /// [`SendFailure::Body`].
    pub fn new(file: File, offset: u64, len: u64) -> io::Result<FileRange> {
        let size = file.metadata()?.len();
        if offset.checked_add(len).is_none_or(|end| end > size) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "range beyond the file's end",
            ));
        }
        Ok(FileRange { file, offset, len })
    }

    /// The whole file.
    pub fn whole(file: File) -> io::Result<FileRange> {
        let len = file.metadata()?.len();
        Ok(FileRange {
            file,
            offset: 0,
            len,
        })
    }

    /// The file.
    pub fn file(&self) -> &File {
        &self.file
    }

    /// The first byte's offset.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// The number of bytes.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether the range is empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The file, offset and length.
    pub fn into_parts(self) -> (File, u64, u64) {
        (self.file, self.offset, self.len)
    }
}

/// Why a response body stream failed. The driver ends the response abruptly
/// (§16.3(4)); the reason is for logs only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamError {
    reason: std::borrow::Cow<'static, str>,
}

impl StreamError {
    /// A failure with a reason for the log.
    pub fn new(reason: impl Into<std::borrow::Cow<'static, str>>) -> StreamError {
        StreamError {
            reason: reason.into(),
        }
    }

    /// The reason.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for StreamError {}

/// The handler's side of a streamed response body: chunks produced on demand.
///
/// `poll_chunk` yields `Some(Ok(chunk))` for each chunk, `None` at a normal
/// end, `Some(Err(e))` on failure. The driver polls it only when the
/// connection can take more, writes each chunk without waiting for the next
/// (an event stream's items reach the client as produced), and drops it when
/// the client goes away, which closes the stream (§16.1(4)).
pub trait ChunkStream {
    /// The next chunk, the end, or the failure.
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>>;
}

/// A streamed body, with its length when known in advance (a `download` of a
/// stored file). With a length the driver sends `content-length`, and the
/// stream must produce exactly that many bytes: more, or an early end, fails
/// the body. Empty chunks are skipped.
pub struct BodyStream {
    source: Option<Box<dyn ChunkStream>>,
    length: Option<u64>,
    sent: u64,
}

impl BodyStream {
    /// A stream of unknown length (chunked in HTTP/1.1, DATA frames until
    /// end of stream in HTTP/2 and HTTP/3).
    pub fn new(source: impl ChunkStream + 'static) -> BodyStream {
        BodyStream {
            source: Some(Box::new(source)),
            length: None,
            sent: 0,
        }
    }

    /// A stream of exactly `length` bytes.
    pub fn with_length(source: impl ChunkStream + 'static, length: u64) -> BodyStream {
        BodyStream {
            source: Some(Box::new(source)),
            length: Some(length),
            sent: 0,
        }
    }

    /// The length, when known.
    pub fn length(&self) -> Option<u64> {
        self.length
    }

    /// Bytes yielded so far.
    pub fn sent(&self) -> u64 {
        self.sent
    }

    /// The next non-empty chunk, checked against the length. After the end or
    /// a failure, `None`.
    pub fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        loop {
            let Some(source) = self.source.as_mut() else {
                return Poll::Ready(None);
            };
            match source.poll_chunk(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => {
                    self.source = None;
                    if self.length.is_some_and(|l| self.sent < l) {
                        return Poll::Ready(Some(Err(StreamError::new(
                            "the stream ended before its stated length",
                        ))));
                    }
                    return Poll::Ready(None);
                }
                Poll::Ready(Some(Err(e))) => {
                    self.source = None;
                    return Poll::Ready(Some(Err(e)));
                }
                Poll::Ready(Some(Ok(chunk))) if chunk.is_empty() => continue,
                Poll::Ready(Some(Ok(chunk))) => {
                    let total = self.sent.saturating_add(chunk.len() as u64);
                    if self.length.is_some_and(|l| total > l) {
                        self.source = None;
                        return Poll::Ready(Some(Err(StreamError::new(
                            "the stream produced more than its stated length",
                        ))));
                    }
                    self.sent = total;
                    return Poll::Ready(Some(Ok(chunk)));
                }
            }
        }
    }

    /// A future of the next chunk.
    pub fn chunk(&mut self) -> NextStreamChunk<'_> {
        NextStreamChunk { stream: self }
    }
}

impl fmt::Debug for BodyStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BodyStream")
            .field("length", &self.length)
            .field("sent", &self.sent)
            .field("ended", &self.source.is_none())
            .finish()
    }
}

/// The future of [`BodyStream::chunk`].
#[derive(Debug)]
#[must_use = "futures do nothing unless polled"]
pub struct NextStreamChunk<'a> {
    stream: &'a mut BodyStream,
}

impl Future for NextStreamChunk<'_> {
    type Output = Option<Result<Bytes, StreamError>>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.stream.poll_chunk(cx)
    }
}

/// A response body.
#[derive(Debug)]
#[non_exhaustive]
pub enum ResponseBody {
    /// No body.
    Empty,
    /// Contiguous bytes.
    Full(Bytes),
    /// Slices written in order.
    Vectored(Vectored),
    /// A range of a file.
    File(FileRange),
    /// Chunks pulled as the connection takes them.
    Stream(BodyStream),
    /// An accepted upgrade: after the head, the connection (or, in HTTP/2 and
    /// HTTP/3, the stream) belongs to the handler. Made only by
    /// [`Upgrade::accept`](super::Upgrade::accept), and written only when it
    /// answers the exchange's own offer ([`UpgradeOffer::answers`](super::UpgradeOffer::answers)).
    Upgrade(UpgradeAccepted),
}

impl ResponseBody {
    /// The body's length when known before it is sent.
    pub fn len(&self) -> Option<u64> {
        match self {
            ResponseBody::Empty => Some(0),
            ResponseBody::Full(b) => Some(b.len() as u64),
            ResponseBody::Vectored(v) => Some(v.len()),
            ResponseBody::File(f) => Some(f.len()),
            ResponseBody::Stream(s) => s.length(),
            ResponseBody::Upgrade(_) => None,
        }
    }

    /// Whether the body is known to be empty.
    pub fn is_empty(&self) -> bool {
        self.len() == Some(0)
    }
}

/// Why a response could not be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResponseError {
    /// An informational status: a handler gives a final response, or 101 for
    /// an upgrade (made by [`Upgrade::accept`](super::Upgrade::accept)).
    Informational,
    /// A body with 204, 205 or 304, which carry none. What a program that
    /// gives one of these statuses a body gets is the web runtime's to
    /// decide (interim: a fault, `internal`; reported as an SF candidate).
    BodyForbidden,
    /// An upgrade body without status 101, or 101 without an upgrade body.
    Upgrade,
}

impl fmt::Display for ResponseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Informational => f.write_str("a response needs a final status"),
            Self::BodyForbidden => f.write_str("this status carries no body"),
            Self::Upgrade => f.write_str("status 101 goes with an accepted upgrade only"),
        }
    }
}

impl std::error::Error for ResponseError {}

/// How a response's delivery ended, reported to the handler that asked with
/// [`Response::watch_send`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SendOutcome {
    /// The head and every byte of the body were handed to the connection
    /// (for `HEAD`, the head only; for an upgrade, the acceptance head).
    /// This is step 13 of §12.5 done.
    Complete {
        /// Body bytes handed over.
        body_bytes: u64,
    },
    /// Delivery stopped part way, or before it began.
    Failed {
        /// Whether the head had been handed over (after which the status
        /// cannot change, §13.6(5)).
        head_sent: bool,
        /// Body bytes handed over before the failure.
        body_bytes: u64,
        /// Why.
        cause: SendFailure,
    },
    /// The driver dropped the response without reporting. A driver never
    /// does this on purpose; it is reported rather than left waiting.
    Abandoned,
}

/// Why a delivery failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SendFailure {
    /// The client went away (connection closed, stream reset).
    PeerGone,
    /// The body failed: the stream returned an error, or a file could not be
    /// read. The response was ended abruptly (§16.3(4)).
    Body,
    /// The grace period of a shutdown ended (§11.8(4)).
    Shutdown,
    /// The client accepted nothing for `ConnectionLimits::send_timeout`.
    Timeout,
    /// The driver would not write the response: an upgrade acceptance that
    /// does not answer this exchange's own offer (see
    /// [`UpgradeOffer`](super::UpgradeOffer)). Nothing was written; the
    /// connection was closed (HTTP/1.1) or the stream reset (HTTP/2,
    /// HTTP/3).
    Rejected,
}

/// The future of [`Response::watch_send`].
#[must_use = "futures do nothing unless polled"]
pub struct Sending {
    rx: oneshot::Receiver<SendOutcome>,
}

impl Future for Sending {
    type Output = SendOutcome;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<SendOutcome> {
        self.rx
            .poll_recv(cx)
            .map(|o| o.unwrap_or(SendOutcome::Abandoned))
    }
}

impl fmt::Debug for Sending {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sending")
    }
}

/// The driver's obligation to report a delivery: [`SendNotice::complete`] or
/// [`SendNotice::fail`], exactly once. Dropping it reports
/// [`SendOutcome::Abandoned`].
pub struct SendNotice {
    tx: Option<oneshot::Sender<SendOutcome>>,
}

impl SendNotice {
    /// Whether the handler is waiting for the report.
    pub fn is_watched(&self) -> bool {
        self.tx.is_some()
    }

    /// Everything was handed over.
    pub fn complete(mut self, body_bytes: u64) {
        if let Some(tx) = self.tx.take() {
            tx.send(SendOutcome::Complete { body_bytes });
        }
    }

    /// Delivery failed.
    pub fn fail(mut self, head_sent: bool, body_bytes: u64, cause: SendFailure) {
        if let Some(tx) = self.tx.take() {
            tx.send(SendOutcome::Failed {
                head_sent,
                body_bytes,
                cause,
            });
        }
    }
}

impl Drop for SendNotice {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            tx.send(SendOutcome::Abandoned);
        }
    }
}

impl fmt::Debug for SendNotice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SendNotice")
            .field("watched", &self.is_watched())
            .finish()
    }
}

/// A response: a head and a body, which the driver writes in that order.
///
/// For a `HEAD` request the driver writes the head, with the length the body
/// would have had when that is known, and drops the body unread. A body is
/// never written for 204, 205 or 304.
pub struct Response {
    head: ResponseHead,
    body: ResponseBody,
    notice: Option<oneshot::Sender<SendOutcome>>,
}

impl Response {
    /// A response. Refuses an informational status other than an upgrade's
    /// 101, a body with 204, 205 or 304, and an upgrade body without 101.
    pub fn new(
        status: Status,
        headers: HeaderList,
        body: ResponseBody,
    ) -> Result<Response, ResponseError> {
        agree(status, &body)?;
        Ok(Response {
            head: ResponseHead { status, headers },
            body,
            notice: None,
        })
    }

    /// The response of [`Upgrade::accept`](super::Upgrade::accept): 101 and
    /// the accepted upgrade, the one pairing [`Response::new`] admits for
    /// them.
    pub(crate) fn accepted_upgrade(headers: HeaderList, accepted: UpgradeAccepted) -> Response {
        Response {
            head: ResponseHead {
                status: Status::SWITCHING_PROTOCOLS,
                headers,
            },
            body: ResponseBody::Upgrade(accepted),
            notice: None,
        }
    }

    /// A response with contiguous bytes.
    pub fn full(
        status: Status,
        headers: HeaderList,
        body: Bytes,
    ) -> Result<Response, ResponseError> {
        let body = if body.is_empty() {
            ResponseBody::Empty
        } else {
            ResponseBody::Full(body)
        };
        Response::new(status, headers, body)
    }

    /// The status.
    pub fn status(&self) -> Status {
        self.head.status
    }

    /// The header fields.
    pub fn headers(&self) -> &HeaderList {
        &self.head.headers
    }

    /// The header fields, to change. The status is fixed once the response is
    /// built, and [`Response::replace_body`] takes only a body that goes with
    /// it, so that the two always agree.
    pub fn headers_mut(&mut self) -> &mut HeaderList {
        &mut self.head.headers
    }

    /// The body.
    pub fn body(&self) -> &ResponseBody {
        &self.body
    }

    /// Puts `body` in the place of the response's body, which is returned.
    /// Refuses a body that [`Response::new`] would refuse with this status;
    /// the response is then as it was.
    ///
    /// The head stays as it is: a field that describes the body
    /// (`content-type`, `content-encoding`, `etag`) is the caller's to
    /// change. A report asked for with [`Response::watch_send`], before or
    /// after, is of the body that is sent.
    pub fn replace_body(&mut self, body: ResponseBody) -> Result<ResponseBody, ResponseError> {
        agree(self.head.status, &body)?;
        Ok(std::mem::replace(&mut self.body, body))
    }

    /// Asks for a report of the delivery: a future of the [`SendOutcome`].
    /// `None` if one was already asked for. The web runtime runs
    /// `after_response` blocks (step 14 of §12.5) once it completes.
    pub fn watch_send(&mut self) -> Option<Sending> {
        if self.notice.is_some() {
            return None;
        }
        let (tx, rx) = oneshot::channel();
        self.notice = Some(tx);
        Some(Sending { rx })
    }

    /// The head, the body and the notice, for the driver that writes them.
    pub fn into_parts(self) -> (ResponseHead, ResponseBody, SendNotice) {
        (self.head, self.body, SendNotice { tx: self.notice })
    }
}

/// Whether a response of this status may have this body.
fn agree(status: Status, body: &ResponseBody) -> Result<(), ResponseError> {
    let upgrade = matches!(body, ResponseBody::Upgrade(_));
    if upgrade != (status == Status::SWITCHING_PROTOCOLS) {
        return Err(ResponseError::Upgrade);
    }
    if status.is_informational() && !upgrade {
        return Err(ResponseError::Informational);
    }
    if !status.is_informational() && status.forbids_body() && !body.is_empty() {
        return Err(ResponseError::BodyForbidden);
    }
    Ok(())
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Response")
            .field("head", &self.head)
            .field("body", &self.body)
            .field("watched", &self.notice.is_some())
            .finish()
    }
}
