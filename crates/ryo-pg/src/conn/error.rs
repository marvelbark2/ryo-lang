//! Why a connection could not be opened.

use std::fmt;
use std::io;
use std::time::Duration;

use super::settings::Address;
use super::wire::WireError;
use crate::api::DbError;

/// The part of an opening that was under way, named by
/// [`ConnectError::TimedOut`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Looking up the host name.
    Resolving,
    /// Connecting the socket.
    Connecting,
    /// Asking for TLS and the handshake.
    Tls,
    /// The startup message, authentication, and what follows up to the first
    /// `ReadyForQuery`.
    Startup,
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Stage::Resolving => "looking up the host name",
            Stage::Connecting => "connecting",
            Stage::Tls => "setting up TLS",
            Stage::Startup => "logging in",
        })
    }
}

/// Why the server's certificate was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CertificateFault {
    /// Its validity has ended.
    Expired,
    /// Its validity has not begun.
    NotYetValid,
    /// It does not name the host of the URL. (Only a subject alternative name
    /// counts; a common name does not.)
    WrongName,
    /// No trusted certificate signed it.
    UnknownIssuer,
    /// Anything else.
    Invalid,
}

/// Why there is no source of trusted certificates.
///
/// The variable or parameter is named, never its value.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TrustError {
    /// `sslrootcert` and `SSL_CERT_FILE` are not given, and none of the usual
    /// files exists.
    NoBundle,
    /// The file cannot be read, or is not PEM.
    Unreadable {
        /// Where the file's name came from.
        source: TrustSource,
        /// What went wrong.
        reason: Box<str>,
    },
    /// The file has no certificate that can be a trust anchor.
    Empty {
        /// Where the file's name came from.
        source: TrustSource,
    },
}

/// Where the file of trusted certificates was named.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustSource {
    /// The URL's `sslrootcert`.
    Parameter,
    /// The environment variable `SSL_CERT_FILE`.
    Variable,
    /// One of the usual files of Linux distributions and macOS: this one.
    System(&'static str),
}

impl fmt::Display for TrustSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrustSource::Parameter => f.write_str("the file named by `sslrootcert`"),
            TrustSource::Variable => f.write_str("the file named by SSL_CERT_FILE"),
            TrustSource::System(path) => f.write_str(path),
        }
    }
}

impl fmt::Display for TrustError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrustError::NoBundle => f.write_str(
                "no trusted certificates to check the database server against: set `sslrootcert` in the database URL, or SSL_CERT_FILE, to a PEM file, or install the system's certificates",
            ),
            TrustError::Unreadable { source, reason } => {
                write!(f, "cannot read {source}: {reason}")
            }
            TrustError::Empty { source } => write!(
                f,
                "{source} holds no certificate that can be trusted as an authority"
            ),
        }
    }
}

impl std::error::Error for TrustError {}

/// A setting of the session that the server did not take, or a property of
/// the database, that the rules rely on (§17.8(6) and the module
/// documentation of [`conn`](crate::conn)).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingMismatch {
    pub(crate) name: &'static str,
    pub(crate) expected: &'static str,
    pub(crate) found: Option<Box<str>>,
}

impl SettingMismatch {
    /// The setting's name, for example `TimeZone`.
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// The value it must have.
    pub fn expected(&self) -> &'static str {
        self.expected
    }

    /// The value the server reported; `None` if it reported none.
    pub fn found(&self) -> Option<&str> {
        self.found.as_deref()
    }
}

impl fmt::Display for SettingMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the database's `{}` ", self.name)?;
        match &self.found {
            Some(found) => write!(f, "is `{found}`")?,
            None => f.write_str("was not reported")?,
        }
        write!(f, "; it must be `{}`", self.expected)
    }
}

impl std::error::Error for SettingMismatch {}

/// Why a connection could not be opened. No variant holds the password or
/// the URL.
#[derive(Debug)]
#[non_exhaustive]
pub enum ConnectError {
    /// The URL names no user, and the operating system does not name one for
    /// this process.
    NoUser,
    /// There is nothing to verify the server's certificate against.
    Trust(TrustError),
    /// The TLS settings could not be made, or the host is not a name that a
    /// certificate can carry.
    TlsSettings(Box<str>),
    /// This platform has no Unix sockets.
    NoUnixSockets,
    /// The deadline passed.
    TimedOut {
        /// What was under way.
        stage: Stage,
        /// The time it was given.
        after: Duration,
    },
    /// No socket could be connected.
    Unreachable {
        /// The address of the settings.
        address: Address,
        /// The error of the last address tried.
        error: io::Error,
    },
    /// The server does not offer TLS.
    TlsRefused,
    /// The server sent more than its one-byte answer to the request for TLS.
    /// Someone between it and the client may have put the bytes there
    /// (CVE-2021-23222).
    BytesBeforeTls,
    /// The server's certificate was refused.
    Certificate {
        /// Why.
        fault: CertificateFault,
        /// The TLS library's words.
        detail: Box<str>,
    },
    /// The TLS handshake failed for another reason.
    Handshake(Box<str>),
    /// The server asks for a password and the settings have none.
    NoPassword,
    /// The server asks for the password in a form that whoever reads the
    /// connection could use, and the connection is not protected.
    UnprotectedPassword {
        /// `cleartext` or `MD5`.
        method: &'static str,
    },
    /// The server asks for a method of authentication this client does not
    /// have.
    UnsupportedAuthentication {
        /// The method.
        method: Box<str>,
    },
    /// The server asks for more rounds of hashing than the client is ready
    /// to spend on it ([`MAX_SCRAM_ITERATIONS`](crate::conn::MAX_SCRAM_ITERATIONS)).
    ScramIterations {
        /// The count the server asked for.
        count: Option<u32>,
    },
    /// The server did not prove that it knows the password: its signature is
    /// wrong or missing. It may not be the server it claims to be.
    ServerNotProven,
    /// The SCRAM exchange failed for another reason.
    Scram(Box<str>),
    /// The server refused the connection: a wrong password, an unknown
    /// database, too many connections.
    Refused(DbError),
    /// The connection was lost, or the server broke the protocol.
    Lost(Box<str>),
    /// The session does not have a property the rules rely on.
    Setting(SettingMismatch),
}

impl ConnectError {
    /// The error in the contract's form: the server's own for a refusal,
    /// otherwise a [`ConnectionLost`](crate::api::ErrorKind::ConnectionLost)
    /// with this error's text.
    pub fn into_db_error(self) -> DbError {
        match self {
            ConnectError::Refused(error) => error,
            other => DbError::connection_lost(other.to_string()),
        }
    }
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConnectError::NoUser => f.write_str(
                "the database URL names no user, and the operating system names none for this process",
            ),
            ConnectError::Trust(error) => error.fmt(f),
            ConnectError::TlsSettings(reason) => write!(f, "cannot set up TLS: {reason}"),
            ConnectError::NoUnixSockets => {
                f.write_str("this platform has no Unix sockets; name a TCP host")
            }
            ConnectError::TimedOut { stage, after } => write!(
                f,
                "the database did not answer within {:.1} s, while {stage}",
                after.as_secs_f64()
            ),
            ConnectError::Unreachable { address, error } => {
                write!(f, "cannot connect to the database at {address}: {error}")
            }
            ConnectError::TlsRefused => f.write_str(
                "the database server does not offer TLS; turn it on there, or choose an unencrypted connection with `sslmode=disable` in the database URL",
            ),
            ConnectError::BytesBeforeTls => f.write_str(
                "the database server sent data before the TLS handshake; the connection may be under attack",
            ),
            ConnectError::Certificate { fault, detail } => {
                f.write_str("the database server's certificate was refused: ")?;
                match fault {
                    CertificateFault::Expired => f.write_str("it has expired"),
                    CertificateFault::NotYetValid => f.write_str("it is not valid yet"),
                    CertificateFault::WrongName => write!(
                        f,
                        "it does not name the host of the database URL as a subject alternative name ({detail})"
                    ),
                    CertificateFault::UnknownIssuer => f.write_str(
                        "no trusted authority signed it; name the authority's PEM file with `sslrootcert`",
                    ),
                    CertificateFault::Invalid => f.write_str(detail),
                }
            }
            ConnectError::Handshake(reason) => write!(f, "the TLS handshake failed: {reason}"),
            ConnectError::NoPassword => f.write_str(
                "the database server asks for a password, and the database URL has none",
            ),
            ConnectError::UnprotectedPassword { method } => write!(
                f,
                "the database server asks for a {method} password over an unencrypted connection; it was not sent. Use TLS, a Unix socket, or scram-sha-256 on the server"
            ),
            ConnectError::UnsupportedAuthentication { method } => write!(
                f,
                "the database server asks for {method} authentication, which is not supported"
            ),
            ConnectError::ScramIterations { count: Some(count) } => write!(
                f,
                "the database server asks for {count} SCRAM iterations; from 1 to {} are accepted",
                super::MAX_SCRAM_ITERATIONS
            ),
            ConnectError::ScramIterations { count: None } => write!(
                f,
                "the database server asks for more SCRAM iterations than the {} accepted",
                super::MAX_SCRAM_ITERATIONS
            ),
            ConnectError::ServerNotProven => f.write_str(
                "the database server did not prove that it knows the password; it may not be the server it claims to be",
            ),
            ConnectError::Scram(reason) => write!(f, "SCRAM authentication failed: {reason}"),
            ConnectError::Refused(error) => {
                write!(f, "the database server refused the connection: {}", error.message())?;
                match error.code() {
                    Some(code) => write!(f, " (SQLSTATE {code})"),
                    None => Ok(()),
                }
            }
            ConnectError::Lost(reason) => {
                write!(f, "the connection was lost while opening it: {reason}")
            }
            ConnectError::Setting(mismatch) => mismatch.fmt(f),
        }
    }
}

impl std::error::Error for ConnectError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConnectError::Trust(error) => Some(error),
            ConnectError::Unreachable { error, .. } => Some(error),
            ConnectError::Refused(error) => Some(error),
            ConnectError::Setting(mismatch) => Some(mismatch),
            _ => None,
        }
    }
}

impl From<TrustError> for ConnectError {
    fn from(error: TrustError) -> ConnectError {
        ConnectError::Trust(error)
    }
}

impl From<SettingMismatch> for ConnectError {
    fn from(mismatch: SettingMismatch) -> ConnectError {
        ConnectError::Setting(mismatch)
    }
}

impl From<WireError> for ConnectError {
    fn from(error: WireError) -> ConnectError {
        ConnectError::Lost(error.to_string().into())
    }
}
