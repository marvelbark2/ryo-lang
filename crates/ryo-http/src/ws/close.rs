//! Close codes, why the server closes, and how a connection ended.

use std::fmt;

/// Longest reason a Close frame can carry, in bytes: a control frame holds
/// at most 125 (RFC 6455 §5.5), two of which are the code.
pub const REASON_MAX: usize = 123;

/// A close code that may travel in a Close frame: 1000 to 1003, 1007 to 1014
/// and 3000 to 4999 (RFC 6455 §7.4, and the IANA registry it set up for 1012
/// to 1014). No other value can be made, so none can be sent.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CloseCode(u16);

impl CloseCode {
    /// 1000: the purpose of the connection is fulfilled.
    pub const NORMAL: CloseCode = CloseCode(1000);
    /// 1001: the server is stopping, or the page was left.
    pub const GOING_AWAY: CloseCode = CloseCode(1001);
    /// 1002: the peer broke the protocol.
    pub const PROTOCOL: CloseCode = CloseCode(1002);
    /// 1003: a kind of message (text or binary) that is not accepted.
    pub const UNSUPPORTED: CloseCode = CloseCode(1003);
    /// 1007: a message whose content is not what its kind promises.
    pub const INVALID: CloseCode = CloseCode(1007);
    /// 1008: refused by policy.
    pub const POLICY: CloseCode = CloseCode(1008);
    /// 1009: a message too large to be accepted.
    pub const TOO_LARGE: CloseCode = CloseCode(1009);
    /// 1011: the server failed.
    pub const INTERNAL: CloseCode = CloseCode(1011);
    /// 1013: overloaded; try again later.
    pub const TRY_AGAIN: CloseCode = CloseCode(1013);

    /// The code `code`, if it may travel in a Close frame. 1005, 1006 and
    /// 1015 are names for what was *not* received and are refused like the
    /// unassigned ones.
    pub const fn new(code: u16) -> Result<CloseCode, CloseError> {
        match code {
            1000..=1003 | 1007..=1014 | 3000..=4999 => Ok(CloseCode(code)),
            _ => Err(CloseError::Code(code)),
        }
    }

    /// The number.
    pub const fn get(self) -> u16 {
        self.0
    }
}

impl fmt::Debug for CloseCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CloseCode({})", self.0)
    }
}

impl fmt::Display for CloseCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A Close frame that cannot be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CloseError {
    /// The code may not travel in a Close frame ([`CloseCode::new`]).
    Code(u16),
    /// The reason is longer than [`REASON_MAX`] bytes; how long it is.
    Reason(usize),
}

impl fmt::Display for CloseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CloseError::Code(c) => write!(f, "{c} is not a close code that can be sent"),
            CloseError::Reason(n) => write!(
                f,
                "a close reason holds at most {REASON_MAX} bytes of UTF-8, not {n}"
            ),
        }
    }
}

impl std::error::Error for CloseError {}

/// Why the server closes a connection: one case for each row of the table of
/// §16.5, and [`CloseCause::Protocol`], which has no row there. Exhaustive,
/// so that a new cause is met by every `match` (D-20).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CloseCause {
    /// Row 1, the handler is done: 1000 ([`CloseCode::NORMAL`]) once the
    /// route's body has run to its end, or whatever code the program chose.
    Finished(CloseCode),
    /// Row 2, the server is stopping (§11.8): 1001.
    Shutdown,
    /// Row 3, text and binary confused: 1003.
    WrongKind,
    /// Row 4, content the handler cannot take: 1007. This module closes with
    /// it for text that is not UTF-8.
    Invalid,
    /// Row 5, the caller has no (or no longer any) right to the connection:
    /// 1008.
    Denied,
    /// Row 6, a message over the size limit: 1009.
    TooLarge,
    /// Row 7, the handler failed in a way no other row names: 1011.
    Failed,
    /// Row 8, more is waiting for this client than may wait: 1013.
    Overflow,
    /// The client broke the protocol: 1002, as RFC 6455 §7.4.1 has it. No row
    /// of §16.5 covers it.
    Protocol,
}

impl CloseCause {
    /// The code sent for this cause.
    pub const fn code(self) -> CloseCode {
        match self {
            CloseCause::Finished(code) => code,
            CloseCause::Shutdown => CloseCode::GOING_AWAY,
            CloseCause::WrongKind => CloseCode::UNSUPPORTED,
            CloseCause::Invalid => CloseCode::INVALID,
            CloseCause::Denied => CloseCode::POLICY,
            CloseCause::TooLarge => CloseCode::TOO_LARGE,
            CloseCause::Failed => CloseCode::INTERNAL,
            CloseCause::Overflow => CloseCode::TRY_AGAIN,
            CloseCause::Protocol => CloseCode::PROTOCOL,
        }
    }
}

/// A close the handler asks for: a cause, and a reason the client reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Close {
    cause: CloseCause,
    reason: String,
}

impl Close {
    /// A close with no reason.
    pub const fn new(cause: CloseCause) -> Close {
        Close {
            cause,
            reason: String::new(),
        }
    }

    /// A close with a reason of at most [`REASON_MAX`] bytes. A longer one
    /// is refused, never cut: where to cut is the caller's to know.
    pub fn with_reason(cause: CloseCause, reason: impl Into<String>) -> Result<Close, CloseError> {
        let reason = reason.into();
        if reason.len() > REASON_MAX {
            return Err(CloseError::Reason(reason.len()));
        }
        Ok(Close { cause, reason })
    }

    /// The program's own close, with the code and reason it gave.
    pub fn requested(code: u16, reason: impl Into<String>) -> Result<Close, CloseError> {
        Close::with_reason(CloseCause::Finished(CloseCode::new(code)?), reason)
    }

    /// Why.
    pub fn cause(&self) -> CloseCause {
        self.cause
    }

    /// The code sent.
    pub fn code(&self) -> CloseCode {
        self.cause.code()
    }

    /// The reason sent; empty for none.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

/// A Close frame's payload: a code and a reason, or nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosePayload {
    /// The code.
    pub code: CloseCode,
    /// The reason; empty for none.
    pub reason: String,
}

/// Which side ended a connection, and how. Exhaustive (D-20).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EndCause {
    /// The server closed it, for this cause.
    Server(CloseCause),
    /// The client's Close frame arrived first.
    Client,
    /// The client's bytes ended, or the connection failed, with no Close
    /// frame.
    Lost,
    /// The client did not answer a ping (§16.4(12)). The connection was
    /// dropped without a closing handshake: there is nobody to complete it
    /// with. No row of §16.5 covers it.
    Unanswered,
}

/// How a connection ended, as the handler is told: decided once, by whatever
/// ended it first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct End {
    cause: EndCause,
    code: u16,
    reason: String,
}

impl End {
    pub(super) fn server(close: Close) -> End {
        End {
            cause: EndCause::Server(close.cause),
            code: close.code().get(),
            reason: close.reason,
        }
    }

    pub(super) fn client(payload: Option<ClosePayload>) -> End {
        let (code, reason) = payload.map_or((1005, String::new()), |p| (p.code.get(), p.reason));
        End {
            cause: EndCause::Client,
            code,
            reason,
        }
    }

    /// Without a Close frame from either side: 1006.
    pub(super) fn abnormal(cause: EndCause) -> End {
        End {
            cause,
            code: 1006,
            reason: String::new(),
        }
    }

    /// The Close frame this ending calls for: the server's own; or the
    /// answer to the client's, which gives its code back and no reason (RFC
    /// 6455 §5.5.1). `None` where there is nobody to send one to.
    pub(super) fn frame(&self) -> Option<Option<ClosePayload>> {
        let code = CloseCode::new(self.code).ok();
        match self.cause {
            EndCause::Server(_) => Some(code.map(|code| ClosePayload {
                code,
                reason: self.reason.clone(),
            })),
            EndCause::Client => Some(code.map(|code| ClosePayload {
                code,
                reason: String::new(),
            })),
            EndCause::Lost | EndCause::Unanswered => None,
        }
    }

    /// Which side ended it, and how.
    pub fn cause(&self) -> EndCause {
        self.cause
    }

    /// The code it ended with: the one the server sent, or the one the
    /// client's Close carried. Two values that no frame can carry stand for
    /// an absence (RFC 6455 §7.4.1): 1005 for a client's Close without a
    /// code, 1006 for a connection that ended without a Close
    /// ([`EndCause::Lost`], [`EndCause::Unanswered`]).
    pub fn code(&self) -> u16 {
        self.code
    }

    /// The reason beside the code; empty for none.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl fmt::Display for End {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let how = match self.cause {
            EndCause::Server(_) => "closed by the server",
            EndCause::Client => "closed by the client",
            EndCause::Lost => "lost without a close",
            EndCause::Unanswered => "dropped: a ping was not answered",
        };
        write!(f, "{how} ({})", self.code)
    }
}
