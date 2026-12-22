//! Helpers for the tests of listeners, TLS and shutdown: a worker-shaped
//! executor, test certificates made at run time, a TLS client, and HTTP
//! clients over it ([`http`]).

#![allow(
    dead_code,
    reason = "each test target compiles this module and uses its own part of it"
)]

pub mod http;
pub mod wire;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use rustls::pki_types::{CertificateDer, ServerName};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use ryo_http::tls::CertificateFiles;

/// Runs `f` as a worker does: a single-threaded runtime with a local task
/// set, timers and I/O enabled.
pub fn local<F: Future>(f: F) -> F::Output {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let set = tokio::task::LocalSet::new();
    set.block_on(&runtime, f)
}

/// Lets every ready local task run until none is left ready: yields enough
/// times for a chain of wake-ups to settle.
pub async fn settle() {
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
}

/// A certificate authority made for one test, and the files it issues,
/// written to a temporary directory removed when it is dropped. No key is
/// ever written anywhere else.
pub struct TestPki {
    ca: CertifiedIssuer<'static, KeyPair>,
    dir: TempDir,
    issued: usize,
}

impl TestPki {
    pub fn new() -> TestPki {
        let mut params = CertificateParams::new(Vec::<String>::new()).expect("params");
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params
            .distinguished_name
            .push(DnType::CommonName, "ryo-http test authority");
        let key = KeyPair::generate().expect("key");
        let ca = CertifiedIssuer::self_signed(params, key).expect("ca");
        TestPki {
            ca,
            dir: tempfile::tempdir().expect("temporary directory"),
            issued: 0,
        }
    }

    /// The authority's certificate, for a client's roots.
    pub fn ca_der(&self) -> CertificateDer<'static> {
        self.ca.der().clone()
    }

    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// Issues a certificate for `names` (with `common_name` as its subject's
    /// common name), writes the chain and the key as PEM files and returns
    /// their paths.
    pub fn issue(&mut self, common_name: &str, names: &[&str]) -> CertificateFiles {
        self.issued += 1;
        let n = self.issued;
        let (cert_pem, key_pem) = self.issue_pem(common_name, names);
        let cert = self.write(&format!("cert-{n}.pem"), &cert_pem);
        let key = self.write(&format!("key-{n}.pem"), &key_pem);
        CertificateFiles::new(cert, key)
    }

    /// Issues a certificate and returns its chain and key as PEM text.
    pub fn issue_pem(&self, common_name: &str, names: &[&str]) -> (String, String) {
        let key = KeyPair::generate().expect("key");
        (self.sign(common_name, names, &key), key.serialize_pem())
    }

    fn sign(&self, common_name: &str, names: &[&str], key: &KeyPair) -> String {
        let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        let mut params = CertificateParams::new(names).expect("params");
        params
            .distinguished_name
            .push(DnType::CommonName, common_name);
        let cert = params.signed_by(key, &self.ca).expect("certificate");
        cert.pem()
    }

    /// Issues another certificate for the key in the file `key`, as a renewal
    /// that keeps its key does; returns the path of its chain.
    pub fn renew(&mut self, common_name: &str, names: &[&str], key: &Path) -> PathBuf {
        self.issued += 1;
        let key = std::fs::read_to_string(key).expect("key file");
        let key = KeyPair::from_pem(&key).expect("key");
        let cert = self.sign(common_name, names, &key);
        self.write(&format!("cert-{}.pem", self.issued), &cert)
    }

    /// Writes `text` to a file of the temporary directory.
    pub fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::write(&path, text).expect("write");
        path
    }
}

/// A TLS client trusting `ca`, offering `alpn` (none if empty).
pub fn client_config(ca: CertificateDer<'static>, alpn: &[&[u8]]) -> Arc<rustls::ClientConfig> {
    client_config_versions(ca, alpn, rustls::DEFAULT_VERSIONS)
}

/// As [`client_config`], with these protocol versions only.
pub fn client_config_versions(
    ca: CertificateDer<'static>,
    alpn: &[&[u8]],
    versions: &[&'static rustls::SupportedProtocolVersion],
) -> Arc<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(ca).expect("root");
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)
        .expect("versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    Arc::new(config)
}

/// Connects to `addr` and runs a client handshake for `server_name`.
pub async fn tls_connect(
    config: Arc<rustls::ClientConfig>,
    addr: std::net::SocketAddr,
    server_name: &str,
) -> std::io::Result<tokio_rustls::client::TlsStream<TcpStream>> {
    tls_over(config, TcpStream::connect(addr).await?, server_name).await
}

/// Runs a client handshake for `server_name` over `io`.
pub async fn tls_over<IO: AsyncRead + AsyncWrite + Unpin>(
    config: Arc<rustls::ClientConfig>,
    io: IO,
    server_name: &str,
) -> std::io::Result<tokio_rustls::client::TlsStream<IO>> {
    let name = ServerName::try_from(server_name.to_owned()).expect("server name");
    tokio_rustls::TlsConnector::from(config)
        .connect(name, io)
        .await
}

/// The end-entity certificate a client was served.
pub fn served_certificate(
    stream: &tokio_rustls::client::TlsStream<TcpStream>,
) -> CertificateDer<'static> {
    let (_, conn) = stream.get_ref();
    conn.peer_certificates().expect("certificates")[0].clone()
}
