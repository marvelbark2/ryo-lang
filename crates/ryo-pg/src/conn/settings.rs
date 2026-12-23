//! The connection settings, from `database.url` (§25.2).
//!
//! The URL is a secret: it holds the password. So nothing in this module
//! gives a part of it back in an error, and the [`Debug`](fmt::Debug) form of
//! [`Settings`] says only whether a password is set. A password that was not
//! percent-encoded can put its pieces anywhere in the URL, the names of
//! parameters included; the parser therefore refuses an ambiguous `@` first,
//! before it looks at anything it might name.

use std::fmt;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

/// The port of a URL that gives none.
pub const DEFAULT_PORT: u16 = 5432;

/// How long opening a connection may take when the URL does not say.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// The longest `connect_timeout` a URL may give, in seconds. There is no
/// value for "wait for ever": opening always has an end.
pub const MAX_CONNECT_TIMEOUT_SECS: u32 = 3600;

/// Where the server listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Address {
    /// A host name or an IP address, over TCP.
    Tcp {
        /// The name or address, without the brackets of an IPv6 address.
        host: Box<str>,
        /// The port.
        port: u16,
    },
    /// A Unix socket: the file `.s.PGSQL.<port>` in a directory.
    Socket {
        /// The directory, an absolute path.
        directory: PathBuf,
        /// The port, which is part of the file's name.
        port: u16,
    },
}

impl Address {
    /// The socket file, for a Unix socket.
    pub fn socket_file(&self) -> Option<PathBuf> {
        match self {
            Address::Tcp { .. } => None,
            Address::Socket { directory, port } => Some(directory.join(format!(".s.PGSQL.{port}"))),
        }
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Address::Tcp { host, port } if host.contains(':') => write!(f, "[{host}]:{port}"),
            Address::Tcp { host, port } => write!(f, "{host}:{port}"),
            Address::Socket { directory, port } => {
                write!(f, "the socket {}/.s.PGSQL.{port}", directory.display())
            }
        }
    }
}

/// Whether a TCP connection is encrypted. A Unix socket never is, whatever
/// this says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tls {
    /// Encrypted, and the server's certificate checked: its chain, and that
    /// it names the host. The default; to write `require`, `verify-ca` or
    /// `verify-full` as the `sslmode` changes nothing.
    Verified,
    /// In the clear. Nothing but `sslmode=disable` asks for it.
    Disabled,
}

/// A password: bytes, never shown.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Password(Vec<u8>);

impl Password {
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("(set)")
    }
}

/// What `database.url` says.
///
/// ```text
/// postgresql://user:password@host:port/database?parameter=value&…
/// ```
///
/// The scheme is `postgres://` or `postgresql://`. Every part is
/// percent-decoded. The host is required, as the URL's host or, for a Unix
/// socket, as the `host` parameter (or a URL host that is a percent-encoded
/// absolute path, `%2Fvar%2Frun%2Fpostgresql`). The parameters:
///
/// | Parameter | Value |
/// |---|---|
/// | `host` | The absolute path of the directory of a Unix socket |
/// | `sslmode` | `require`, `verify-ca`, `verify-full` (all: TLS, verified; the default) or `disable` |
/// | `sslrootcert` | A PEM file, then the only source of trusted certificates |
/// | `application_name` | The name the server shows for the connection |
/// | `connect_timeout` | Whole seconds, 1 to 3600, for the whole opening; 10 if absent (a pool allows up to a second more, see [`pool`](crate::pool)) |
///
/// Everything else is an error ([`SettingsError`]): a parameter that is not
/// in the table or is given twice, more than one host, a URL that is not
/// well formed. So are `prefer` and `allow`, which fall back to an
/// unencrypted connection in silence.
///
/// No `PG*` environment variable and no password file is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    user: Option<Box<str>>,
    password: Option<Password>,
    address: Address,
    database: Option<Box<str>>,
    tls: Tls,
    root_cert: Option<PathBuf>,
    application_name: Option<Box<str>>,
    connect_timeout: Duration,
}

impl Settings {
    /// Reads a URL (the same as [`FromStr`]).
    pub fn parse(url: &str) -> Result<Settings, SettingsError> {
        parse(url)
    }

    /// The user; `None` means the operating system's user.
    pub fn user(&self) -> Option<&str> {
        self.user.as_deref()
    }

    /// Whether there is a password.
    pub fn has_password(&self) -> bool {
        self.password.is_some()
    }

    pub(crate) fn password(&self) -> Option<&Password> {
        self.password.as_ref()
    }

    /// Where the server listens.
    pub fn address(&self) -> &Address {
        &self.address
    }

    /// The database; `None` leaves the choice to the server, which takes the
    /// one named like the user.
    pub fn database(&self) -> Option<&str> {
        self.database.as_deref()
    }

    /// Whether a TCP connection is encrypted and verified.
    pub fn tls(&self) -> Tls {
        self.tls
    }

    /// The PEM file of `sslrootcert`.
    pub fn root_cert(&self) -> Option<&Path> {
        self.root_cert.as_deref()
    }

    /// The application name.
    pub fn application_name(&self) -> Option<&str> {
        self.application_name.as_deref()
    }

    /// The time the whole opening may take.
    pub fn connect_timeout(&self) -> Duration {
        self.connect_timeout
    }
}

impl FromStr for Settings {
    type Err = SettingsError;

    fn from_str(url: &str) -> Result<Settings, SettingsError> {
        parse(url)
    }
}

/// A part of the URL that has no parameter name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UrlPart {
    /// The user name.
    User,
    /// The password.
    Password,
    /// The host.
    Host,
    /// The port.
    Port,
    /// The database name.
    Database,
    /// The list of parameters after `?`.
    Parameters,
}

impl fmt::Display for UrlPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            UrlPart::User => "the user",
            UrlPart::Password => "the password",
            UrlPart::Host => "the host",
            UrlPart::Port => "the port",
            UrlPart::Database => "the database name",
            UrlPart::Parameters => "the list of parameters",
        })
    }
}

/// What is wrong with a database URL. No variant holds a value of the URL.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SettingsError {
    /// The scheme is not `postgres://` or `postgresql://`.
    Scheme,
    /// The URL has a space, a control character, a `#`, or an `@` that could
    /// belong to the password: such characters must be percent-encoded.
    Unencoded {
        /// The character's description.
        what: &'static str,
    },
    /// A part cannot be read.
    Part {
        /// Which part.
        part: UrlPart,
        /// What is wrong with it.
        problem: &'static str,
    },
    /// There is no host.
    NoHost,
    /// There is a second host.
    SecondHost,
    /// A parameter that is not one of [`Settings`]'s. The name is given only
    /// when it is a plain word.
    UnknownParameter {
        /// The parameter.
        name: Option<Box<str>>,
    },
    /// A parameter given twice.
    RepeatedParameter {
        /// The parameter.
        name: &'static str,
    },
    /// A parameter whose value cannot be used.
    Parameter {
        /// The parameter.
        name: &'static str,
        /// What is wrong with its value.
        problem: &'static str,
    },
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the database URL is not valid: ")?;
        match self {
            SettingsError::Scheme => {
                f.write_str("it must begin with postgres:// or postgresql://")
            }
            SettingsError::Unencoded { what } => {
                write!(f, "it has {what} that must be percent-encoded")
            }
            SettingsError::Part { part, problem } => write!(f, "{part} {problem}"),
            SettingsError::NoHost => f.write_str(
                "it names no host; give one, or the directory of a Unix socket as the parameter `host`",
            ),
            SettingsError::SecondHost => {
                f.write_str("it names more than one host; one is supported")
            }
            SettingsError::UnknownParameter { name } => {
                match name {
                    Some(name) => write!(f, "the parameter `{name}` is not supported")?,
                    None => f.write_str("it has a parameter that is not supported")?,
                }
                f.write_str(
                    "; the parameters are `host`, `sslmode`, `sslrootcert`, `application_name` and `connect_timeout`",
                )
            }
            SettingsError::RepeatedParameter { name } => {
                write!(f, "the parameter `{name}` is given twice")
            }
            SettingsError::Parameter { name, problem } => {
                write!(f, "the parameter `{name}` {problem}")
            }
        }
    }
}

impl std::error::Error for SettingsError {}

fn part(part: UrlPart, problem: &'static str) -> SettingsError {
    SettingsError::Part { part, problem }
}

fn parse(url: &str) -> Result<Settings, SettingsError> {
    let rest = url
        .strip_prefix("postgres://")
        .or_else(|| url.strip_prefix("postgresql://"))
        .ok_or(SettingsError::Scheme)?;
    if rest.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err(SettingsError::Unencoded {
            what: "a space or a control character",
        });
    }
    if rest.contains('#') {
        return Err(SettingsError::Unencoded { what: "a `#`" });
    }
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    // One `@`, and it ends the password. Any other may come from a password
    // that holds `@`, `/` or `?` unencoded; then the pieces found below
    // would be pieces of the password, so nothing further is read.
    if tail.contains('@') || authority.matches('@').count() > 1 {
        return Err(SettingsError::Unencoded { what: "an `@`" });
    }
    let (credentials, host_and_port) = match authority.split_once('@') {
        Some((credentials, host)) => (Some(credentials), host),
        None => (None, authority),
    };
    let (path, query) = match tail.split_once('?') {
        Some((path, query)) => (path, query),
        None => (tail, ""),
    };

    let (mut user, mut password) = (None, None);
    if let Some(credentials) = credentials {
        let (name, secret) = match credentials.split_once(':') {
            Some((name, secret)) => (name, secret),
            None => (credentials, ""),
        };
        if !name.is_empty() {
            user = Some(decode_text(name).map_err(|p| part(UrlPart::User, p))?);
        }
        if !secret.is_empty() {
            let bytes = decode(secret).map_err(|p| part(UrlPart::Password, p))?;
            password = Some(Password(bytes));
        }
    }

    let database = match path.strip_prefix('/') {
        None | Some("") => None,
        Some(name) if name.contains('/') => {
            return Err(part(
                UrlPart::Database,
                "has a `/`, which must be percent-encoded",
            ));
        }
        Some(name) => Some(decode_text(name).map_err(|p| part(UrlPart::Database, p))?),
    };

    let (url_host, port) = split_port(host_and_port)?;
    let parameters = Parameters::parse(query)?;

    let address = match (url_host.is_empty(), parameters.host) {
        (true, None) => return Err(SettingsError::NoHost),
        (false, Some(_)) => return Err(SettingsError::SecondHost),
        (true, Some(directory)) => Address::Socket { directory, port },
        (false, None) => host_address(url_host, port)?,
    };
    let tls = parameters.tls.unwrap_or(Tls::Verified);
    Ok(Settings {
        user,
        password,
        address,
        database,
        tls,
        root_cert: parameters.root_cert,
        application_name: parameters.application_name,
        connect_timeout: parameters
            .connect_timeout
            .unwrap_or(DEFAULT_CONNECT_TIMEOUT),
    })
}

/// Splits `host:port`, still encoded, keeping the brackets of an IPv6
/// address.
fn split_port(text: &str) -> Result<(&str, u16), SettingsError> {
    if text.contains(',') {
        return Err(SettingsError::SecondHost);
    }
    let (host, port) = if text.starts_with('[') {
        let end = text
            .find(']')
            .ok_or_else(|| part(UrlPart::Host, "has a `[` without its `]`"))?;
        let (host, rest) = text.split_at(end + 1);
        match rest.strip_prefix(':') {
            Some(port) => (host, Some(port)),
            None if rest.is_empty() => (host, None),
            None => {
                return Err(part(UrlPart::Host, "has text after the `]`"));
            }
        }
    } else {
        match text.split_once(':') {
            Some((_, port)) if port.contains(':') => {
                return Err(part(
                    UrlPart::Host,
                    "has more than one `:`; an IPv6 address is written in brackets, `[::1]`",
                ));
            }
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        }
    };
    let port = match port {
        None => DEFAULT_PORT,
        Some(digits) => {
            let valid = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
            let number = if valid { digits.parse().ok() } else { None };
            number
                .filter(|port| *port != 0)
                .ok_or_else(|| part(UrlPart::Port, "is not a number from 1 to 65535"))?
        }
    };
    Ok((host, port))
}

fn host_address(encoded: &str, port: u16) -> Result<Address, SettingsError> {
    if let Some(inner) = encoded.strip_prefix('[') {
        let inner = inner.trim_end_matches(']');
        return match inner.parse::<std::net::Ipv6Addr>() {
            Ok(address) => Ok(Address::Tcp {
                host: address.to_string().into(),
                port,
            }),
            Err(_) => Err(part(UrlPart::Host, "in brackets is not an IPv6 address")),
        };
    }
    let host = decode_text(encoded).map_err(|p| part(UrlPart::Host, p))?;
    if host.starts_with('/') {
        return Ok(Address::Socket {
            directory: PathBuf::from(&*host),
            port,
        });
    }
    let plain = host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if host.len() > 253 || !(plain || host.parse::<IpAddr>().is_ok()) {
        return Err(part(
            UrlPart::Host,
            "is not a host name (a name with other letters is written in its `xn--` form)",
        ));
    }
    Ok(Address::Tcp { host, port })
}

/// The parameters after `?`.
#[derive(Default)]
struct Parameters {
    host: Option<PathBuf>,
    tls: Option<Tls>,
    root_cert: Option<PathBuf>,
    application_name: Option<Box<str>>,
    connect_timeout: Option<Duration>,
}

impl Parameters {
    fn parse(query: &str) -> Result<Parameters, SettingsError> {
        let mut out = Parameters::default();
        if query.is_empty() {
            return Ok(out);
        }
        for item in query.split('&') {
            let (name, value) = match item.split_once('=') {
                Some(pair) => pair,
                None => (item, ""),
            };
            if name.is_empty() {
                return Err(part(
                    UrlPart::Parameters,
                    "has an entry that is not `name=value`",
                ));
            }
            let name = decode_text(name).unwrap_or_default();
            match &*name {
                "host" => set(&mut out.host, "host", value, |v| {
                    if value.contains(',') {
                        return Err(SettingsError::SecondHost);
                    }
                    if !v.starts_with('/') {
                        return Err(SettingsError::Parameter {
                            name: "host",
                            problem: "must be the absolute path of a socket directory; a host name goes before the `/`",
                        });
                    }
                    Ok(PathBuf::from(v))
                })?,
                "sslmode" => set(&mut out.tls, "sslmode", value, |v| match v {
                    "require" | "verify-ca" | "verify-full" => Ok(Tls::Verified),
                    "disable" => Ok(Tls::Disabled),
                    "prefer" | "allow" => Err(SettingsError::Parameter {
                        name: "sslmode",
                        problem: "cannot be `prefer` or `allow`, which fall back to an unencrypted connection in silence; use `require`, or `disable` to choose no encryption",
                    }),
                    _ => Err(SettingsError::Parameter {
                        name: "sslmode",
                        problem: "must be `require`, `verify-ca`, `verify-full` or `disable`",
                    }),
                })?,
                "sslrootcert" => {
                    set(&mut out.root_cert, "sslrootcert", value, |v| {
                        Ok(PathBuf::from(v))
                    })?;
                }
                "application_name" => {
                    set(&mut out.application_name, "application_name", value, |v| {
                        Ok(v.into())
                    })?;
                }
                "connect_timeout" => {
                    set(&mut out.connect_timeout, "connect_timeout", value, |v| {
                        let digits = v.bytes().all(|b| b.is_ascii_digit());
                        let seconds = if digits { v.parse::<u32>().ok() } else { None };
                        seconds
                            .filter(|s| (1..=MAX_CONNECT_TIMEOUT_SECS).contains(s))
                            .map(|s| Duration::from_secs(u64::from(s)))
                            .ok_or(SettingsError::Parameter {
                                name: "connect_timeout",
                                problem: "must be a whole number of seconds from 1 to 3600",
                            })
                    })?;
                }
                other => {
                    let word = !other.is_empty()
                        && other.len() <= 63
                        && other
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
                    return Err(SettingsError::UnknownParameter {
                        name: word.then(|| other.into()),
                    });
                }
            }
        }
        Ok(out)
    }
}

/// Decodes `value` into `slot`, refusing a repeated or empty parameter.
fn set<T>(
    slot: &mut Option<T>,
    name: &'static str,
    value: &str,
    read: impl FnOnce(&str) -> Result<T, SettingsError>,
) -> Result<(), SettingsError> {
    if slot.is_some() {
        return Err(SettingsError::RepeatedParameter { name });
    }
    if value.is_empty() {
        return Err(SettingsError::Parameter {
            name,
            problem: "has no value",
        });
    }
    if value.contains('=') {
        return Err(SettingsError::Parameter {
            name,
            problem: "has a second `=`, which must be percent-encoded",
        });
    }
    let value = decode_text(value).map_err(|problem| SettingsError::Parameter { name, problem })?;
    *slot = Some(read(&value)?);
    Ok(())
}

/// Percent-decodes `text`. The protocol sends names and values as
/// NUL-terminated strings, so a NUL is refused here.
fn decode(text: &str) -> Result<Vec<u8>, &'static str> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        if byte != b'%' {
            out.push(byte);
            continue;
        }
        let digits = tail.split_first_chunk::<2>().and_then(|([a, b], tail)| {
            let high = char::from(*a).to_digit(16)?;
            let low = char::from(*b).to_digit(16)?;
            Some(((high * 16 + low) as u8, tail))
        });
        match digits {
            None => return Err("has a `%` that is not followed by two hexadecimal digits"),
            Some((0, _)) => return Err("has a NUL"),
            Some((byte, tail)) => {
                out.push(byte);
                rest = tail;
            }
        }
    }
    Ok(out)
}

/// Percent-decodes `text`, which must then be UTF-8.
fn decode_text(text: &str) -> Result<Box<str>, &'static str> {
    String::from_utf8(decode(text)?)
        .map(String::into_boxed_str)
        .map_err(|_| "is not UTF-8")
}
