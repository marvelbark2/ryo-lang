//! Messages: whole, never fragments.

use std::fmt;
use std::str::Utf8Error;

use bytes::Bytes;

/// One message, as the application sees it: every fragment joined, the
/// masking gone. Exhaustive: RFC 6455 has no third kind (D-20).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// Text: valid UTF-8, checked.
    Text(Text),
    /// Bytes.
    Binary(Bytes),
}

impl Message {
    /// The payload, whichever the kind. Shared, not copied.
    pub fn as_bytes(&self) -> &Bytes {
        match self {
            Message::Text(t) => &t.0,
            Message::Binary(b) => b,
        }
    }

    /// The payload's length in bytes.
    pub fn len(&self) -> usize {
        self.as_bytes().len()
    }

    /// Whether the payload is empty.
    pub fn is_empty(&self) -> bool {
        self.as_bytes().is_empty()
    }
}

/// The payload of a text message: bytes that are known to be UTF-8.
///
/// Cloning shares the bytes, so one encoded payload can be sent to every
/// subscriber of a topic without a copy.
#[derive(Clone, PartialEq, Eq)]
pub struct Text(Bytes);

impl Text {
    /// Text whose UTF-8 the caller has checked.
    pub(super) fn checked(bytes: Bytes) -> Text {
        debug_assert!(std::str::from_utf8(&bytes).is_ok());
        Text(bytes)
    }

    /// The text. Linear in its length: with no `unsafe` code here, the bytes
    /// are checked again on the way to a `str`. A decoder that reads bytes
    /// takes [`Text::as_bytes`], which costs nothing.
    pub fn as_str(&self) -> &str {
        // Every constructor checks, so the empty string is never returned
        // in place of something else.
        std::str::from_utf8(&self.0).unwrap_or_default()
    }

    /// The bytes of the text, valid UTF-8.
    pub fn as_bytes(&self) -> &Bytes {
        &self.0
    }

    /// The bytes of the text, valid UTF-8.
    pub fn into_bytes(self) -> Bytes {
        self.0
    }
}

impl From<String> for Text {
    fn from(s: String) -> Text {
        Text(Bytes::from(s))
    }
}

impl From<&'static str> for Text {
    fn from(s: &'static str) -> Text {
        Text(Bytes::from_static(s.as_bytes()))
    }
}

/// Checks that the bytes are UTF-8; shares them.
impl TryFrom<Bytes> for Text {
    type Error = Utf8Error;
    fn try_from(bytes: Bytes) -> Result<Text, Utf8Error> {
        std::str::from_utf8(&bytes)?;
        Ok(Text(bytes))
    }
}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_str().fmt(f)
    }
}
