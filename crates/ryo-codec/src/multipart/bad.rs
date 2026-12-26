//! Why a body is refused, and why a reading ended without one.

use std::error::Error;
use std::fmt;

use ryo_rt::abi::Fault;

/// Why a `multipart/form-data` body cannot be read: the answer is
/// `BadRequest`. None of them says what the client has sent.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum BadRequest {
    /// The `Content-Type` has no boundary that can be used.
    NoBoundary,
    /// The body breaks the format, or stops before its last delimiter.
    Malformed,
    /// A head or a text has bytes that are no characters.
    NotUtf8,
    /// A head has more than [`MAX_HEAD`](super::MAX_HEAD) bytes.
    HeadTooLong,
    /// There are more than [`MAX_PAIRS`](crate::form::MAX_PAIRS) parts.
    TooManyParts,
    /// What the form has in memory is more than
    /// [`MAX_TEXT`](super::MAX_TEXT) bytes.
    TextTooLong,
}

impl fmt::Display for BadRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BadRequest::NoBoundary => "the media type of the form has no valid boundary",
            BadRequest::Malformed => "the form is not well formed, or not complete",
            BadRequest::NotUtf8 => "a text of the form is not UTF-8",
            BadRequest::HeadTooLong => "the headers of a part are too long",
            BadRequest::TooManyParts => "the form has too many parts",
            BadRequest::TextTooLong => "the texts of the form are too long",
        })
    }
}

impl Error for BadRequest {}

/// Why [`read`](super::read()) gave no [`Multipart`](super::Multipart).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Stopped<E> {
    /// The source has failed, with this. The caller knows what to answer: for
    /// a body over its limit `PayloadTooLarge`.
    Source(E),
    /// The body is no form.
    BadRequest(BadRequest),
    /// The body could not be kept.
    Fault(Fault),
}

impl<E> From<BadRequest> for Stopped<E> {
    fn from(reason: BadRequest) -> Self {
        Stopped::BadRequest(reason)
    }
}

impl<E> From<Fault> for Stopped<E> {
    fn from(fault: Fault) -> Self {
        Stopped::Fault(fault)
    }
}

impl<E: fmt::Display> fmt::Display for Stopped<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Stopped::Source(e) => e.fmt(f),
            Stopped::BadRequest(reason) => reason.fmt(f),
            Stopped::Fault(fault) => f.write_str(&fault.message),
        }
    }
}

impl<E: Error + 'static> Error for Stopped<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            // Its message is this one's already.
            Stopped::Source(e) => e.source(),
            Stopped::BadRequest(_) | Stopped::Fault(_) => None,
        }
    }
}
