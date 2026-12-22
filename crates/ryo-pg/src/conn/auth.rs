//! The startup exchange: the startup message, authentication, and what the
//! server reports before its first `ReadyForQuery`.

use bytes::BytesMut;
use postgres_protocol::authentication::md5_hash;
use postgres_protocol::authentication::sasl::{ChannelBinding, SCRAM_SHA_256, ScramSha256};
use postgres_protocol::message::frontend;

use super::BackendKey;
use super::error::ConnectError;
use super::message::{Message, Reader, ServerFields};
use super::session::{Reported, STARTUP};
use super::settings::{Password, Settings};
use super::wire::{Wire, WireError};
use crate::api::TxStatus;

/// The most SCRAM iterations a server may ask for. The hash runs on the
/// worker's own thread, which serves nothing else meanwhile, and a server
/// that has not proven who it is chooses the count. PostgreSQL's default is
/// 4,096; `scram_iterations` (version 16) can raise it.
pub const MAX_SCRAM_ITERATIONS: u32 = 100_000;

/// What the exchange leaves behind.
pub(super) struct Session {
    pub(super) key: Option<BackendKey>,
    pub(super) reported: Reported,
}

/// How far authentication has come. Every state but the last names the one
/// request that may come next, so a server cannot skip a step of SCRAM, ask
/// for another method in the middle, or ask twice.
enum Auth {
    /// Nothing was asked yet.
    Start,
    /// A password was sent; only the outcome may follow.
    PasswordSent,
    /// The client's first SCRAM message was sent.
    ScramFirst(ScramSha256),
    /// The proof was sent; the server's signature must follow.
    ScramProof(ScramSha256),
    /// The server's signature was right; only the outcome may follow.
    ServerProven,
    /// `AuthenticationOk` was read.
    Done,
}

/// Runs the exchange on a fresh stream. The caller bounds its time.
pub(super) async fn log_in(
    wire: &mut Wire,
    settings: &Settings,
    user: &str,
) -> Result<Session, ConnectError> {
    let mut parameters = vec![("user", user)];
    parameters.extend(settings.database().map(|name| ("database", name)));
    parameters.extend(
        settings
            .application_name()
            .map(|name| ("application_name", name)),
    );
    parameters.extend(STARTUP);
    frontend::startup_message(parameters, wire.out()).map_err(unencodable)?;

    let mut auth = Auth::Start;
    let mut session = Session {
        key: None,
        reported: Reported::default(),
    };
    loop {
        std::future::poll_fn(|cx| wire.poll_message(cx)).await?;
        let protected = wire.is_protected();
        let (tag, body) = wire.front();
        match (tag, &auth) {
            (b'E', _) => {
                let error = ServerFields::check(tag, body)?.to_error();
                return Err(ConnectError::Refused(error));
            }
            (b'N', _) => {
                ServerFields::check(tag, body)?;
            }
            (b'R', _) => {
                let mut answer = BytesMut::new();
                let request = Request {
                    settings,
                    user,
                    protected,
                };
                auth = request.answer(auth, body, &mut answer)?;
                wire.out().extend_from_slice(&answer);
            }
            (b'K', Auth::Done) => {
                let mut reader = Reader { tag, rest: body };
                let key = BackendKey {
                    process_id: reader.i32()?,
                    secret_key: reader.i32()?,
                };
                reader.end()?;
                session.key = Some(key);
            }
            (b'S', Auth::Done) => {
                if let Message::ParameterStatus { name, value } = Message::parse(tag, body)? {
                    session.reported.set(name, value);
                }
            }
            (b'Z', Auth::Done) => match Message::parse(tag, body)? {
                Message::Ready(TxStatus::Idle) => return Ok(session),
                _ => {
                    return Err(WireError::violation("a new session inside a transaction").into());
                }
            },
            _ => {
                return Err(WireError::violation(format!(
                    "a message of type `{}` while logging in",
                    char::from(tag).escape_default()
                ))
                .into());
            }
        }
    }
}

struct Request<'a> {
    settings: &'a Settings,
    user: &'a str,
    protected: bool,
}

impl Request<'_> {
    /// Answers an authentication request, or refuses it.
    fn answer(&self, auth: Auth, body: &[u8], out: &mut BytesMut) -> Result<Auth, ConnectError> {
        let mut reader = Reader {
            tag: b'R',
            rest: body,
        };
        let code = reader.i32()?;
        match (code, auth) {
            // AuthenticationOk. After a SCRAM exchange it is believed only
            // once the server has proven that it knows the password. Without
            // one the server trusts the client, or has checked it by itself.
            (0, Auth::Start | Auth::PasswordSent | Auth::ServerProven) => {
                reader.end()?;
                Ok(Auth::Done)
            }
            (0, Auth::ScramFirst(_) | Auth::ScramProof(_)) => Err(ConnectError::ServerNotProven),
            (3, Auth::Start) => {
                reader.end()?;
                let password = self.reveal("cleartext")?;
                frontend::password_message(password.bytes(), out).map_err(unencodable)?;
                Ok(Auth::PasswordSent)
            }
            (5, Auth::Start) => {
                let salt = reader.array()?;
                reader.end()?;
                let password = self.reveal("MD5")?;
                let hash = md5_hash(self.user.as_bytes(), password.bytes(), salt);
                frontend::password_message(hash.as_bytes(), out).map_err(unencodable)?;
                Ok(Auth::PasswordSent)
            }
            (10, Auth::Start) => {
                let mut offered = Vec::new();
                loop {
                    match reader.bytes()? {
                        [] => break,
                        name => offered.push(String::from_utf8_lossy(name)),
                    }
                }
                reader.end()?;
                if !offered.iter().any(|name| name == SCRAM_SHA_256) {
                    return Err(ConnectError::UnsupportedAuthentication {
                        method: format!("SASL ({})", offered.join(", ")).into(),
                    });
                }
                let password = self.password()?;
                // Not `unrequested`: that would claim that this client can
                // bind the channel, and a server that can would take the
                // claim, made to it over TLS, for a sign of an attack.
                let scram = ScramSha256::new(password.bytes(), ChannelBinding::unsupported());
                frontend::sasl_initial_response(SCRAM_SHA_256, scram.message(), out)
                    .map_err(unencodable)?;
                Ok(Auth::ScramFirst(scram))
            }
            (11, Auth::ScramFirst(mut scram)) => {
                check_iterations(reader.rest)?;
                scram.update(reader.rest).map_err(scram_failed)?;
                frontend::sasl_response(scram.message(), out).map_err(unencodable)?;
                Ok(Auth::ScramProof(scram))
            }
            (12, Auth::ScramProof(mut scram)) => {
                if let Some(error) = reader.rest.strip_prefix(b"e=") {
                    let error = String::from_utf8_lossy(error).into_owned();
                    return Err(ConnectError::Scram(error.into()));
                }
                scram
                    .finish(reader.rest)
                    .map_err(|_| ConnectError::ServerNotProven)?;
                Ok(Auth::ServerProven)
            }
            (0 | 3 | 5 | 10..=12, _) => {
                Err(WireError::violation("an authentication request out of its order").into())
            }
            (other, _) => {
                let method = match other {
                    2 => "Kerberos V5".into(),
                    7 | 8 => "GSSAPI".into(),
                    9 => "SSPI".into(),
                    other => format!("an unknown ({other})").into(),
                };
                Err(ConnectError::UnsupportedAuthentication { method })
            }
        }
    }

    fn password(&self) -> Result<&Password, ConnectError> {
        self.settings.password().ok_or(ConnectError::NoPassword)
    }

    /// The password, for a method that shows it, or a hash as good as it, to
    /// whoever reads the connection.
    fn reveal(&self, method: &'static str) -> Result<&Password, ConnectError> {
        if !self.protected {
            return Err(ConnectError::UnprotectedPassword { method });
        }
        self.password()
    }
}

/// Bounds the iteration count of the server's first SCRAM message
/// (`r=…,s=…,i=…`) before the hash is computed. A message of another form is
/// left to the SCRAM code, which refuses it.
fn check_iterations(message: &[u8]) -> Result<(), ConnectError> {
    let digits = message
        .rsplit(|byte| *byte == b',')
        .next()
        .and_then(|last| last.strip_prefix(b"i="))
        .and_then(|digits| std::str::from_utf8(digits).ok())
        .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
    let Some(digits) = digits else { return Ok(()) };
    // A number that does not fit is as good as too large.
    let count = digits.parse::<u32>().ok();
    match count {
        Some(1..=MAX_SCRAM_ITERATIONS) => Ok(()),
        count => Err(ConnectError::ScramIterations { count }),
    }
}

fn scram_failed(error: std::io::Error) -> ConnectError {
    ConnectError::Scram(error.to_string().into())
}

/// The encoder refuses only a NUL, which the settings refuse already, and a
/// message longer than the protocol can say.
fn unencodable(error: std::io::Error) -> ConnectError {
    ConnectError::Lost(error.to_string().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Of the bound itself nothing is hashed here: that takes a while
    /// without optimization.
    #[test]
    fn iterations_are_accepted_up_to_the_bound() {
        let check = |count: u32| check_iterations(format!("r=a,s=b,i={count}").as_bytes());
        for count in [1, 4_096, MAX_SCRAM_ITERATIONS] {
            assert!(check(count).is_ok(), "{count}");
        }
        for count in [0, MAX_SCRAM_ITERATIONS + 1, u32::MAX] {
            let refused = check(count);
            assert!(
                matches!(refused, Err(ConnectError::ScramIterations { count: Some(c) }) if c == count),
                "{count}: {refused:?}"
            );
        }
    }
}
