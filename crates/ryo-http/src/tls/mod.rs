//! TLS: certificates loaded from PEM files and reloaded in place, and the
//! acceptor that negotiates HTTP/2 or HTTP/1.1 by ALPN.
//!
//! # Use
//!
//! [`TlsAcceptor::new`] loads a [`TlsConfig`]'s certificates and builds
//! the rustls configuration once; the acceptor is `Send` and `Sync` and is
//! shared by every worker. [`listen::serve`](crate::listen::serve) passes
//! each accepted stream to [`TlsAcceptor::accept`] and drives the
//! [`TlsConnection`]'s stream with the protocol named by
//! [`TlsConnection::protocol`].
//! [`Certificates::reload`], called whenever the operator asks (a signal, a
//! file watch: the caller's choice), re-reads every file and replaces all
//! certificates at once, or none: a handshake in progress keeps the
//! certificate it started with, and the next one uses the new set.
//!
//! # Decisions, and the alternatives rejected
//!
//! 1. **Carried from 0.1's `tls.rs`:** PEM loading of a certificate chain
//!    and a private key (any of PKCS #8, PKCS #1, SEC 1), the check that the
//!    key matches the certificate, the aws-lc-rs provider, TLS 1.2 and 1.3
//!    with a configurable minimum, and certificates chosen by the client's
//!    server name (SNI) with a default.
//! 2. **Not carried:** 0.1 matched `*.example.com` against any depth of
//!    sub-domain; here a wildcard covers exactly one label, as the
//!    certificate itself does for a client (RFC 6125 §6.4.3), so a name it
//!    cannot serve falls to the default instead of a certificate the client
//!    will reject. Host tables are sorted vectors searched by bisection, not
//!    hash maps, so nothing depends on hash order. 0.1's option to reject a
//!    request whose `Host` differs from the server name is not here: it is a
//!    check on the request, for the web runtime, not on the handshake.
//! 3. **Reload replaces the whole set or nothing.** A reload that fails on
//!    any file keeps every certificate as it was and returns the error, so a
//!    half-written renewal never serves a mismatched pair. Reloads run one
//!    at a time, each from reading the files to putting them in place, so
//!    that of two at once the later one's files are kept. The set is behind
//!    a read-write lock read once per handshake (an uncontended atomic, no
//!    allocation); a lock-free swap would need a crate outside the approved
//!    list for a difference no handshake can measure.
//! 4. **ALPN offers `h2` then `http/1.1`**, in the server's order of
//!    preference. A client that offers neither fails the handshake with
//!    `no_application_protocol` (RFC 7301 §3.2); a client that offers no
//!    ALPN at all gets HTTP/1.1. [`TlsConfig::http2`] withdraws `h2`.
//! 5. **No 0-RTT data** (rustls's default): early data can be replayed,
//!    and nothing in the request path can tell a replay.
//! 6. **A handshake has a deadline** ([`TlsConfig::handshake_timeout`]): a
//!    client that connects and sends nothing holds a connection only that
//!    long. The deadline is tokio's timer, not the shutdown's clock: it
//!    belongs to the connection, which ends with the worker anyway.
//! 7. **The stream is tokio-rustls's.** The acceptor is the driver's side of
//!    the boundary (the transport interface names no TLS type); a wrapper
//!    type would only forward every method to it.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::{self, PemObject};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::{ServerConfig, SupportedProtocolVersion};
use tokio::io::{AsyncRead, AsyncWrite};

/// The longest a handshake may take unless configured.
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// A certificate chain and its private key, as PEM files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CertificateFiles {
    /// The chain, end-entity certificate first.
    pub cert: PathBuf,
    /// The private key (PKCS #8, PKCS #1 or SEC 1).
    pub key: PathBuf,
}

impl CertificateFiles {
    /// The chain in `cert`, the key in `key`.
    pub fn new(cert: impl Into<PathBuf>, key: impl Into<PathBuf>) -> CertificateFiles {
        CertificateFiles {
            cert: cert.into(),
            key: key.into(),
        }
    }
}

/// The oldest protocol version accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TlsVersion {
    /// TLS 1.2 and 1.3.
    Tls12,
    /// TLS 1.3 only.
    Tls13,
}

/// The protocol a TLS connection carries, as ALPN chose it.
///
/// Consumers match it to pick a driver, so it is exhaustive (D-20).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    /// `http/1.1`, or no ALPN offered.
    Http11,
    /// `h2`.
    Http2,
}

impl Protocol {
    /// The ALPN protocol identifier.
    pub fn alpn(self) -> &'static [u8] {
        match self {
            Protocol::Http11 => b"http/1.1",
            Protocol::Http2 => b"h2",
        }
    }
}

/// How TLS is terminated.
///
/// Fields are public and the struct is `#[non_exhaustive]`: start from
/// [`TlsConfig::new`] and assign.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TlsConfig {
    /// The certificate for a client that sends no server name, or one no
    /// host below matches.
    pub default: CertificateFiles,
    /// Certificates by server name: `api.example.com`, or `*.example.com`
    /// for exactly one label in place of `*`. Names are compared without
    /// case and without a trailing dot.
    pub hosts: Vec<(String, CertificateFiles)>,
    /// The oldest version accepted.
    pub min_version: TlsVersion,
    /// Whether `h2` is offered by ALPN.
    pub http2: bool,
    /// The longest a handshake may take.
    pub handshake_timeout: Duration,
}

impl TlsConfig {
    /// `default` for every name; TLS 1.2 and 1.3; `h2` and `http/1.1`;
    /// [`DEFAULT_HANDSHAKE_TIMEOUT`].
    pub fn new(default: CertificateFiles) -> TlsConfig {
        TlsConfig {
            default,
            hosts: Vec::new(),
            min_version: TlsVersion::Tls12,
            http2: true,
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
        }
    }
}

/// A certificate or a configuration could not be loaded.
#[derive(Debug)]
#[non_exhaustive]
pub enum TlsError {
    /// A file could not be read.
    Read {
        /// The file.
        path: PathBuf,
        /// What the system said.
        source: io::Error,
    },
    /// A file is not well-formed PEM.
    Pem {
        /// The file.
        path: PathBuf,
        /// What is wrong.
        reason: String,
    },
    /// The certificate file holds no certificate.
    NoCertificate {
        /// The file.
        path: PathBuf,
    },
    /// The key file holds no private key.
    NoPrivateKey {
        /// The file.
        path: PathBuf,
    },
    /// The private key, or the certificate it was checked against, cannot
    /// be used.
    Key {
        /// The key file.
        path: PathBuf,
        /// What is wrong.
        reason: String,
    },
    /// The private key is not the certificate's.
    KeyMismatch {
        /// The certificate file.
        cert: PathBuf,
        /// The key file.
        key: PathBuf,
    },
    /// A server name of [`TlsConfig::hosts`] is not a host name.
    Host {
        /// The name, as configured.
        name: String,
        /// What is wrong.
        reason: &'static str,
    },
    /// Two entries of [`TlsConfig::hosts`] name the same host.
    DuplicateHost {
        /// The name, normalized.
        name: String,
    },
    /// rustls refused the configuration.
    Config(String),
}

impl fmt::Display for TlsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, source } => {
                write!(f, "cannot read the TLS file `{}`: {source}", path.display())
            }
            Self::Pem { path, reason } => {
                write!(
                    f,
                    "the TLS file `{}` is not valid PEM: {reason}",
                    path.display()
                )
            }
            Self::NoCertificate { path } => {
                write!(f, "`{}` holds no certificate", path.display())
            }
            Self::NoPrivateKey { path } => {
                write!(f, "`{}` holds no private key", path.display())
            }
            Self::Key { path, reason } => {
                write!(
                    f,
                    "the private key in `{}` cannot be used: {reason}",
                    path.display()
                )
            }
            Self::KeyMismatch { cert, key } => write!(
                f,
                "the private key in `{}` is not the key of the certificate in `{}`",
                key.display(),
                cert.display()
            ),
            Self::Host { name, reason } => {
                write!(f, "`{name}` cannot name a TLS host: {reason}")
            }
            Self::DuplicateHost { name } => {
                write!(f, "the TLS host `{name}` is configured twice")
            }
            Self::Config(reason) => write!(f, "TLS configuration refused: {reason}"),
        }
    }
}

impl std::error::Error for TlsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// A handshake failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum HandshakeError {
    /// It did not complete within [`TlsConfig::handshake_timeout`].
    Timeout,
    /// The peer broke off or sent what TLS refuses (an alert was sent where
    /// one applies, such as `no_application_protocol`).
    Io(io::Error),
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => f.write_str("the TLS handshake timed out"),
            Self::Io(e) => write!(f, "the TLS handshake failed: {e}"),
        }
    }
}

impl std::error::Error for HandshakeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Timeout => None,
        }
    }
}

/// A server name pattern of [`TlsConfig::hosts`], normalized.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Pattern {
    /// An exact name.
    Exact(String),
    /// `*.` and this suffix: any one label, then the suffix.
    Wildcard(String),
}

/// Checks a DNS host name (lower case already, no trailing dot): labels of
/// letters, digits and inner hyphens, 1 to 63 bytes each, 253 bytes in all.
fn check_dns_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("it is empty");
    }
    if name.len() > 253 {
        return Err("it is longer than 253 characters");
    }
    for label in name.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err("each label must have 1 to 63 characters");
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err("only letters, digits, hyphens and dots may appear");
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err("a label may not begin or end with a hyphen");
        }
    }
    Ok(())
}

/// Lower case, without a trailing dot.
fn normalize(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    match lower.strip_suffix('.') {
        Some(s) => s.to_owned(),
        None => lower,
    }
}

impl Pattern {
    fn parse(raw: &str) -> Result<Pattern, TlsError> {
        let bad = |reason| TlsError::Host {
            name: raw.to_owned(),
            reason,
        };
        let name = normalize(raw);
        if name.parse::<std::net::IpAddr>().is_ok() {
            return Err(bad("an address is not a server name (RFC 6066 §3)"));
        }
        match name.strip_prefix("*.") {
            Some(suffix) => {
                check_dns_name(suffix).map_err(bad)?;
                if !suffix.contains('.') {
                    return Err(bad(
                        "a wildcard needs at least two labels after `*.` (not `*.com`)",
                    ));
                }
                Ok(Pattern::Wildcard(suffix.to_owned()))
            }
            None => {
                check_dns_name(&name).map_err(bad)?;
                Ok(Pattern::Exact(name))
            }
        }
    }
}

/// One loaded set of certificates.
#[derive(Debug)]
struct Loaded {
    default: Arc<CertifiedKey>,
    /// Sorted by name.
    exact: Vec<(String, Arc<CertifiedKey>)>,
    /// Sorted by suffix.
    wildcard: Vec<(String, Arc<CertifiedKey>)>,
}

impl Loaded {
    fn select(&self, server_name: Option<&str>) -> Arc<CertifiedKey> {
        let Some(raw) = server_name else {
            return self.default.clone();
        };
        let name = normalize(raw);
        let find = |table: &[(String, Arc<CertifiedKey>)], key: &str| {
            table
                .binary_search_by(|(k, _)| k.as_str().cmp(key))
                .ok()
                .map(|i| table[i].1.clone())
        };
        if let Some(key) = find(&self.exact, &name) {
            return key;
        }
        if let Some((_, suffix)) = name.split_once('.')
            && let Some(key) = find(&self.wildcard, suffix)
        {
            return key;
        }
        self.default.clone()
    }
}

/// The files of a set, kept to reload them.
#[derive(Debug)]
struct Files {
    default: CertificateFiles,
    /// Sorted, duplicates refused.
    hosts: Vec<(Pattern, CertificateFiles)>,
}

struct Store {
    files: Files,
    provider: Arc<CryptoProvider>,
    current: RwLock<Arc<Loaded>>,
    /// Held by a reload from its first read to its swap. Handshakes never
    /// take it.
    reloading: Mutex<()>,
    generation: AtomicU64,
}

/// The certificates of an acceptor: shared, `Send` and `Sync`, reloadable.
#[derive(Clone)]
pub struct Certificates {
    store: Arc<Store>,
}

fn load_pair(
    files: &CertificateFiles,
    provider: &CryptoProvider,
) -> Result<Arc<CertifiedKey>, TlsError> {
    let pem_error = |path: &Path, e: pem::Error| match e {
        pem::Error::Io(source) => TlsError::Read {
            path: path.to_owned(),
            source,
        },
        other => TlsError::Pem {
            path: path.to_owned(),
            reason: other.to_string(),
        },
    };
    let chain = CertificateDer::pem_file_iter(&files.cert)
        .map_err(|e| pem_error(&files.cert, e))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| pem_error(&files.cert, e))?;
    if chain.is_empty() {
        return Err(TlsError::NoCertificate {
            path: files.cert.clone(),
        });
    }
    let key = match PrivateKeyDer::from_pem_file(&files.key) {
        Ok(key) => key,
        Err(pem::Error::NoItemsFound) => {
            return Err(TlsError::NoPrivateKey {
                path: files.key.clone(),
            });
        }
        Err(e) => return Err(pem_error(&files.key, e)),
    };
    match CertifiedKey::from_der(chain, key, provider) {
        Ok(certified) => Ok(Arc::new(certified)),
        Err(rustls::Error::InconsistentKeys(rustls::InconsistentKeys::KeyMismatch)) => {
            Err(TlsError::KeyMismatch {
                cert: files.cert.clone(),
                key: files.key.clone(),
            })
        }
        Err(e) => Err(TlsError::Key {
            path: files.key.clone(),
            reason: e.to_string(),
        }),
    }
}

impl Files {
    fn new(config: &TlsConfig) -> Result<Files, TlsError> {
        let mut hosts = config
            .hosts
            .iter()
            .map(|(name, files)| Ok((Pattern::parse(name)?, files.clone())))
            .collect::<Result<Vec<_>, TlsError>>()?;
        hosts.sort_by(|a, b| a.0.cmp(&b.0));
        if let Some(w) = hosts.windows(2).find(|w| w[0].0 == w[1].0) {
            let name = match &w[0].0 {
                Pattern::Exact(n) => n.clone(),
                Pattern::Wildcard(s) => format!("*.{s}"),
            };
            return Err(TlsError::DuplicateHost { name });
        }
        Ok(Files {
            default: config.default.clone(),
            hosts,
        })
    }

    fn load(&self, provider: &CryptoProvider) -> Result<Loaded, TlsError> {
        let default = load_pair(&self.default, provider)?;
        let mut exact = Vec::new();
        let mut wildcard = Vec::new();
        // `hosts` is sorted with every exact name before every wildcard, and
        // each kind by name, so both tables come out sorted.
        for (pattern, files) in &self.hosts {
            let key = load_pair(files, provider)?;
            match pattern {
                Pattern::Exact(n) => exact.push((n.clone(), key)),
                Pattern::Wildcard(s) => wildcard.push((s.clone(), key)),
            }
        }
        Ok(Loaded {
            default,
            exact,
            wildcard,
        })
    }
}

impl Certificates {
    /// Loads every certificate of `config`.
    pub fn load(config: &TlsConfig) -> Result<Certificates, TlsError> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let files = Files::new(config)?;
        let loaded = files.load(&provider)?;
        Ok(Certificates {
            store: Arc::new(Store {
                files,
                provider,
                current: RwLock::new(Arc::new(loaded)),
                reloading: Mutex::new(()),
                generation: AtomicU64::new(0),
            }),
        })
    }

    /// Reads every file again. On success the new set replaces the old one
    /// for every handshake that starts afterwards; on any error nothing
    /// changes and the error is returned (decision 3). Waits for a reload
    /// already running.
    pub fn reload(&self) -> Result<(), TlsError> {
        // The lock guards no data, so a panic while it was held left nothing
        // half done.
        let _one_at_a_time = self
            .store
            .reloading
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let loaded = self.store.files.load(&self.store.provider)?;
        *self
            .store
            .current
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Arc::new(loaded);
        self.store.generation.fetch_add(1, Ordering::Release);
        Ok(())
    }

    /// How many reloads have succeeded.
    pub fn generation(&self) -> u64 {
        self.store.generation.load(Ordering::Acquire)
    }

    /// The certificate chain served to a client that sends `server_name`
    /// (or none), end-entity first.
    pub fn chain_for(&self, server_name: Option<&str>) -> Vec<CertificateDer<'static>> {
        self.current().select(server_name).cert.clone()
    }

    fn current(&self) -> Arc<Loaded> {
        self.store
            .current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl fmt::Debug for Certificates {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Certificates")
            .field("files", &self.store.files)
            .field("generation", &self.generation())
            .finish()
    }
}

/// The resolver rustls asks for each handshake's certificate.
#[derive(Debug)]
struct Resolver(Certificates);

impl ResolvesServerCert for Resolver {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.current().select(client_hello.server_name()))
    }
}

/// Terminates TLS on accepted connections. `Send`, `Sync` and cheap to
/// clone: one is shared by every worker.
#[derive(Clone)]
pub struct TlsAcceptor {
    inner: tokio_rustls::TlsAcceptor,
    certificates: Certificates,
    handshake_timeout: Duration,
}

impl TlsAcceptor {
    /// Loads `config`'s certificates and builds the acceptor.
    pub fn new(config: &TlsConfig) -> Result<TlsAcceptor, TlsError> {
        let certificates = Certificates::load(config)?;
        let versions: &[&'static SupportedProtocolVersion] = match config.min_version {
            TlsVersion::Tls12 => &[&rustls::version::TLS13, &rustls::version::TLS12],
            TlsVersion::Tls13 => &[&rustls::version::TLS13],
        };
        let mut server = ServerConfig::builder_with_provider(certificates.store.provider.clone())
            .with_protocol_versions(versions)
            .map_err(|e| TlsError::Config(e.to_string()))?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Resolver(certificates.clone())));
        server.alpn_protocols = if config.http2 {
            vec![
                Protocol::Http2.alpn().to_vec(),
                Protocol::Http11.alpn().to_vec(),
            ]
        } else {
            vec![Protocol::Http11.alpn().to_vec()]
        };
        // The server's order of cipher suites, not the client's.
        server.ignore_client_order = true;
        Ok(TlsAcceptor {
            inner: tokio_rustls::TlsAcceptor::from(Arc::new(server)),
            certificates,
            handshake_timeout: config.handshake_timeout,
        })
    }

    /// The certificates, to reload them.
    pub fn certificates(&self) -> &Certificates {
        &self.certificates
    }

    /// Runs the server side of a handshake on `io`, within the handshake
    /// deadline.
    pub async fn accept<IO>(&self, io: IO) -> Result<TlsConnection<IO>, HandshakeError>
    where
        IO: AsyncRead + AsyncWrite + Unpin,
    {
        let stream = match tokio::time::timeout(self.handshake_timeout, self.inner.accept(io)).await
        {
            Ok(Ok(stream)) => stream,
            Ok(Err(e)) => return Err(HandshakeError::Io(e)),
            Err(_) => return Err(HandshakeError::Timeout),
        };
        let (_, conn) = stream.get_ref();
        let protocol = match conn.alpn_protocol() {
            Some(p) if p == Protocol::Http2.alpn() => Protocol::Http2,
            // `http/1.1`, or no ALPN: rustls agrees on nothing else.
            _ => Protocol::Http11,
        };
        let server_name = conn.server_name().map(normalize);
        Ok(TlsConnection {
            stream,
            protocol,
            server_name,
        })
    }
}

impl fmt::Debug for TlsAcceptor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsAcceptor")
            .field("certificates", &self.certificates)
            .field("handshake_timeout", &self.handshake_timeout)
            .finish()
    }
}

/// A connection whose handshake completed.
#[derive(Debug)]
#[non_exhaustive]
pub struct TlsConnection<IO> {
    /// The decrypted stream.
    pub stream: tokio_rustls::server::TlsStream<IO>,
    /// The protocol ALPN chose.
    pub protocol: Protocol,
    /// The server name the client sent (SNI), normalized; `None` if it sent
    /// none.
    pub server_name: Option<String>,
}
