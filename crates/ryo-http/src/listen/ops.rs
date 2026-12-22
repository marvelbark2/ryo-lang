//! The operational listener: the separate socket that health, readiness
//! and metrics are served on.
//!
//! It is bound to the loopback address unless configured otherwise, and it
//! cannot exist without a token ([`OpsConfig`] takes one): a request is
//! served only if it carries `Authorization: Bearer <token>`, and answered
//! 401 otherwise ([`RequireToken`]). [`OpsListener::serve`] is the only way
//! to serve its connections, and puts the handler behind the token itself:
//! no caller can forget to. 0.1's admin listener answered on every interface
//! without authentication; nothing is served that way now.
//!
//! One path reaches the guarded handler without the token: a request refused
//! at step 1 of §12.5 (malformed, too large, too slow) goes to its
//! [`Handler::refuse`], since no credentials were read. **Whoever writes the
//! operational handler must treat `refuse` as public**: its answer may say
//! that the request was refused, and nothing about the server.
//!
//! Its connections trust no proxy, whatever the application's trust: they
//! carry a [`ConnectionConfig`] of their own with no range in it.
//!
//! §25.2 names no key for this listener (unknown keys are errors there), so
//! its address and token are set through this interface only (SFI-112).
//!
//! The listener takes part in the shutdown like any other (§11.8(1)
//! says every connection): it stops accepting when the worker it runs on
//! begins stopping.

use std::fmt;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroUsize;
use std::rc::Rc;
use std::sync::Arc;

use bytes::Bytes;
use subtle::ConstantTimeEq;

use super::{AcceptReport, BindError, Settings, WorkerListener, socket};
use crate::api::Handler;
use crate::api::{
    HeaderList, HeaderName, HeaderValue, Headers, Refusal, Request, Response, Scheme, Status,
};
use crate::limits::ConnectionConfig;
use crate::shutdown::Drain;

/// The operational listener's port when none is configured (0.1's admin
/// port).
pub const DEFAULT_OPS_PORT: u16 = 9090;

/// Connections the operational listener keeps open at once, unless
/// configured: probes and scrapes need few, and the limit bounds what a
/// local client can hold.
pub const DEFAULT_OPS_CONNECTIONS: usize = 64;

/// A bearer token for the operational listener.
///
/// At least [`OpsToken::MIN_LEN`] characters of the `token68` alphabet of
/// RFC 9110 §11.2 (letters, digits, `-._~+/`, then optional trailing `=`),
/// so that it travels in an `Authorization` field unchanged. Its `Debug`
/// form never shows it.
#[derive(Clone)]
pub struct OpsToken {
    secret: Box<[u8]>,
}

/// Why a token was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OpsTokenError {
    /// Shorter than [`OpsToken::MIN_LEN`].
    TooShort {
        /// Its length.
        len: usize,
    },
    /// A character outside `token68`, or `=` before the end.
    Character {
        /// Its byte position, from 0.
        position: usize,
    },
}

impl fmt::Display for OpsTokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort { len } => write!(
                f,
                "the operational token has {len} characters; it needs at least {}",
                OpsToken::MIN_LEN
            ),
            Self::Character { position } => write!(
                f,
                "the operational token has a character outside letters, digits and `-._~+/` \
                 (or `=` before its end) at position {position}"
            ),
        }
    }
}

impl std::error::Error for OpsTokenError {}

fn is_token68_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'+' | b'/')
}

/// Removes optional white space (spaces and tabs) at both ends.
fn trim_ows(mut v: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', rest @ ..] = v {
        v = rest;
    }
    while let [rest @ .., b' ' | b'\t'] = v {
        v = rest;
    }
    v
}

impl OpsToken {
    /// The shortest token accepted: 16 characters of `token68` are at least
    /// 96 bits when drawn at random.
    pub const MIN_LEN: usize = 16;

    /// Checks a token.
    pub fn new(token: &str) -> Result<OpsToken, OpsTokenError> {
        let b = token.as_bytes();
        let body = b.iter().rposition(|&c| c != b'=').map_or(0, |i| i + 1);
        if let Some(position) = b[..body].iter().position(|&c| !is_token68_char(c)) {
            return Err(OpsTokenError::Character { position });
        }
        if body == 0 && !b.is_empty() {
            return Err(OpsTokenError::Character { position: 0 });
        }
        if b.len() < OpsToken::MIN_LEN {
            return Err(OpsTokenError::TooShort { len: b.len() });
        }
        Ok(OpsToken { secret: b.into() })
    }

    /// Whether `headers` carry this token: exactly one `Authorization`
    /// field, of the `Bearer` scheme (in any case, RFC 9110 §11.1), whose
    /// credentials equal the token. The comparison takes the same time
    /// whatever the token's content; only its length can be learnt from
    /// timing.
    pub fn verify(&self, headers: Headers<'_>) -> bool {
        let mut fields = headers.get_all("authorization");
        let (Some(value), None) = (fields.next(), fields.next()) else {
            return false;
        };
        let value = trim_ows(value);
        let Some(space) = value.iter().position(|&b| b == b' ') else {
            return false;
        };
        let (scheme, credentials) = value.split_at(space);
        if !scheme.eq_ignore_ascii_case(b"bearer") {
            return false;
        }
        trim_ows(credentials).ct_eq(&self.secret).into()
    }
}

impl fmt::Debug for OpsToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OpsToken(<redacted>)")
    }
}

/// How the operational listener listens.
///
/// Fields are public and the struct is `#[non_exhaustive]`: start from
/// [`OpsConfig::new`] and assign.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct OpsConfig {
    /// The address. Loopback ([`DEFAULT_OPS_PORT`] on 127.0.0.1) unless
    /// set: any other address is the configuration's explicit choice.
    pub addr: SocketAddr,
    /// The token every request must carry.
    pub token: OpsToken,
    /// Most connections of this listener open at once (back-pressure
    /// beyond). The application's connections do not count.
    pub max_connections: NonZeroUsize,
}

impl OpsConfig {
    /// The operational listener on 127.0.0.1, port [`DEFAULT_OPS_PORT`],
    /// requiring `token`.
    pub fn new(token: OpsToken) -> OpsConfig {
        OpsConfig {
            addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_OPS_PORT),
            token,
            max_connections: NonZeroUsize::new(DEFAULT_OPS_CONNECTIONS)
                .unwrap_or(NonZeroUsize::MIN),
        }
    }
}

/// The operational listener's socket: one socket, without `SO_REUSEPORT`
/// (no other process may share its port), clear text, trusting no proxy
/// (its clients connect to it directly).
#[derive(Debug)]
pub struct OpsListener {
    listener: WorkerListener,
    token: OpsToken,
}

impl OpsListener {
    /// Opens the socket.
    pub fn bind(config: &OpsConfig) -> Result<OpsListener, BindError> {
        let err = |source| BindError {
            addr: config.addr,
            source,
        };
        let socket = socket::bind(config.addr, 128, false).map_err(err)?;
        let local = socket.local_addr().map_err(err)?;
        let settings = Arc::new(Settings {
            local,
            max_connections: Some(config.max_connections),
            nodelay: true,
            scheme: Scheme::Http,
            connection: ConnectionConfig::default(),
        });
        Ok(OpsListener {
            listener: WorkerListener {
                socket,
                worker: 0,
                settings,
            },
            token: config.token.clone(),
        })
    }

    /// The address the socket listens on.
    pub fn local_addr(&self) -> SocketAddr {
        self.listener.local_addr()
    }

    /// Whether the socket has `SO_REUSEPORT` set (it never has).
    pub fn reuses_port(&self) -> io::Result<bool> {
        self.listener.reuses_port()
    }

    /// The token requests must carry.
    pub fn token(&self) -> &OpsToken {
        &self.token
    }

    /// `handler` behind this listener's token, as [`OpsListener::serve`]
    /// serves it.
    pub fn guard<H: Handler>(&self, handler: H) -> RequireToken<H> {
        RequireToken::new(handler, self.token.clone())
    }

    /// Accepts connections until the worker begins stopping, as
    /// [`WorkerListener::accept_loop`], and spawns a local task to serve
    /// each, in clear text, with `handler` behind the token. Runs in the
    /// worker's `LocalSet`.
    ///
    /// The connections themselves are not handed out: one served without
    /// the token would show the server's state to whoever reaches the port.
    pub async fn serve<H>(self, drain: Drain, handler: H) -> io::Result<AcceptReport>
    where
        H: Handler + 'static,
    {
        let guarded = Rc::new(self.guard(handler));
        let accept = self.listener.accept_loop(drain, move |accepted| {
            let guarded = guarded.clone();
            tokio::task::spawn_local(async move {
                // Without TLS no handshake can fail, and how a probe's
                // connection ended is of no interest.
                let _ = super::serve(accepted, None, &*guarded).await;
            });
        });
        accept.await
    }
}

/// 401: the request carries no valid credentials (RFC 9110 §15.5.2).
const UNAUTHORIZED: Status = match Status::new(401) {
    Some(s) => s,
    None => panic!("401 is a status"),
};

/// A handler that serves only requests carrying a token, and answers every
/// other request 401 with `WWW-Authenticate: Bearer` (RFC 6750 §3) without
/// calling the handler it guards.
///
/// Refusals at step 1 of §12.5 go to the guarded handler's
/// [`Handler::refuse`] **unauthenticated**: a refused request carries no
/// verified credentials, and its answer is an error either way. That method
/// must reveal nothing about the server.
#[derive(Debug)]
pub struct RequireToken<H> {
    inner: H,
    token: OpsToken,
}

impl<H> RequireToken<H> {
    /// `inner`, served only to requests carrying `token`.
    pub fn new(inner: H, token: OpsToken) -> RequireToken<H> {
        RequireToken { inner, token }
    }

    /// The guarded handler.
    pub fn inner(&self) -> &H {
        &self.inner
    }
}

/// The answer to a request without the token: no body, not to be cached.
fn unauthorized() -> Option<Response> {
    let mut headers = HeaderList::new();
    headers
        .append(
            HeaderName::from_static("www-authenticate"),
            HeaderValue::from_static("Bearer"),
        )
        .ok()?;
    headers
        .append(
            HeaderName::from_static("cache-control"),
            HeaderValue::from_static("no-store"),
        )
        .ok()?;
    Response::full(UNAUTHORIZED, headers, Bytes::new()).ok()
}

impl<H: Handler> Handler for RequireToken<H> {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        if self.token.verify(request.head.headers()) {
            self.inner.serve(request).await
        } else {
            unauthorized()
        }
    }

    fn refuse<'r>(&'r self, refusal: Refusal<'r>) -> impl Future<Output = Option<Response>> + 'r {
        self.inner.refuse(refusal)
    }
}
