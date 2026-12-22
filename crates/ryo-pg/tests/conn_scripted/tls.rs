//! TLS: what is accepted, what is refused, and that nothing falls back.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, date_time_ymd,
};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use ryo_pg::api::{Deadline, TxStatus};
use ryo_pg::conn::{
    CertificateFault, ConnectError, Connector, Settings, Stage, TrustError, TrustSource,
};

use super::server::{
    PASSWORD, Peer, Server, authentication_ok, be, error, greeting, request, serve, serve_all,
    verifier,
};
use super::{connect, one, soon};

/// An authority made for one test, and its PEM file.
pub struct Authority {
    issuer: Issuer<'static, KeyPair>,
    directory: tempfile::TempDir,
}

impl Authority {
    pub fn new(name: &str) -> Authority {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::CommonName, name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let certificate = params.self_signed(&key).unwrap();
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("ca.pem"), certificate.pem()).unwrap();
        Authority {
            issuer: Issuer::new(params, key),
            directory,
        }
    }

    pub fn file(&self) -> PathBuf {
        self.directory.path().join("ca.pem")
    }

    /// An authority that this one has signed, and its certificate.
    fn authority(&self, name: &str) -> (Authority, CertificateDer<'static>) {
        let mut below = Authority::new(name);
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::CommonName, name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let certificate = params.signed_by(&key, &self.issuer).unwrap();
        below.issuer = Issuer::new(params, key);
        (below, certificate.der().clone())
    }

    /// A server certificate for `names`, changed by `change`.
    pub fn server(
        &self,
        names: &[&str],
        change: impl FnOnce(&mut CertificateParams),
    ) -> Arc<ServerConfig> {
        self.chain(names, change, Vec::new())
    }

    /// [`Authority::server`], sent with the certificates `above` it.
    fn chain(
        &self,
        names: &[&str],
        change: impl FnOnce(&mut CertificateParams),
        above: Vec<CertificateDer<'static>>,
    ) -> Arc<ServerConfig> {
        let key = KeyPair::generate().unwrap();
        let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        let mut params = CertificateParams::new(names).unwrap();
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        change(&mut params);
        let certificate = params.signed_by(&key, &self.issuer).unwrap();
        let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert([vec![certificate.der().clone()], above].concat(), key)
            .unwrap();
        Arc::new(config)
    }
}

/// A URL that names `host`, with TLS as it is without a parameter for it, and
/// `roots` as the trusted file.
pub fn url(server: &Server, host: &str, roots: &Path) -> String {
    format!(
        "postgresql://ada:{PASSWORD}@{host}:{}/app?sslrootcert={}",
        server.port,
        roots.display()
    )
}

/// Accepts TLS with `config`; the client must give up in the handshake.
fn refused_by_client(config: Arc<ServerConfig>) -> Server {
    serve(move |peer| {
        let mut peer = peer.over_tls(config);
        let mut nothing = [0];
        let read = std::io::Read::read(&mut peer.stream, &mut nothing);
        assert!(
            matches!(read, Err(_) | Ok(0)),
            "the client went on: {read:?}"
        );
    })
}

fn fault(error: &ConnectError) -> CertificateFault {
    match error {
        ConnectError::Certificate { fault, .. } => *fault,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn tls_is_the_default_and_carries_a_session() {
    let authority = Authority::new("the test authority");
    // `sslmode` left out, and each of the values that mean the same. By name
    // and by address.
    for (host, mode) in [
        ("localhost", ""),
        ("127.0.0.1", ""),
        ("localhost", "&sslmode=require"),
        ("localhost", "&sslmode=verify-ca"),
        ("localhost", "&sslmode=verify-full"),
    ] {
        let config = authority.server(&["localhost", "127.0.0.1"], |_| {});
        let server = serve(move |peer| {
            let mut peer = peer.over_tls(config);
            peer.startup();
            peer.scram("4096", verifier);
            peer.send(&greeting());
            assert_eq!(peer.until_sync(), "PBDES");
            peer.send(&[super::server::select(&[7]), super::server::ready(b'I')].concat());
            // A goodbye, and the end of the stream in good order.
            peer.expect(b'X');
            peer.expect_end();
        });
        let url = url(&server, host, &authority.file()) + mode;
        let mut conn = connect(&url).await.unwrap();
        assert!(conn.is_tls());
        let reply = conn.run(&one("SELECT 7")).await;
        let results = reply.into_result().unwrap();
        let row = results[0].rows().row(0).unwrap();
        assert_eq!(row.get(0), Some(&7_i64.to_be_bytes()[..]));
        assert_eq!(conn.status(), TxStatus::Idle);
        conn.close().await;
        server.finish();
    }
}

/// Over verified TLS a server may ask for the password itself.
#[tokio::test]
async fn a_readable_password_is_sent_over_verified_tls() {
    let authority = Authority::new("the test authority");
    let config = authority.server(&["localhost"], |_| {});
    let server = serve(move |peer| {
        let mut peer = peer.over_tls(config);
        peer.startup();
        peer.send(&request(3, &[]));
        assert_eq!(peer.expect(b'p'), [PASSWORD.as_bytes(), b"\0"].concat());
        peer.send(&greeting());
    });
    connect(&url(&server, "localhost", &authority.file()))
        .await
        .unwrap();
    server.finish();
}

#[tokio::test]
async fn a_certificate_that_does_not_verify_is_refused() {
    type Change = fn(&mut CertificateParams);
    let authority = Authority::new("the test authority");
    let nothing: Change = |_| {};
    let cases: [(&str, &str, Change, CertificateFault); 6] = [
        (
            "expired",
            "localhost",
            |params| {
                params.not_before = date_time_ymd(2001, 1, 1);
                params.not_after = date_time_ymd(2002, 1, 1);
            },
            CertificateFault::Expired,
        ),
        (
            "not valid yet",
            "localhost",
            |params| params.not_before = date_time_ymd(4000, 1, 1),
            CertificateFault::NotYetValid,
        ),
        (
            "another name",
            "db.example.com",
            nothing,
            CertificateFault::WrongName,
        ),
        (
            "a name for an address",
            "127.0.0.2",
            nothing,
            CertificateFault::WrongName,
        ),
        (
            // The common name says the host, the alternative names do not.
            "only the common name",
            "db.example.com",
            |params| {
                params
                    .distinguished_name
                    .push(DnType::CommonName, "localhost")
            },
            CertificateFault::WrongName,
        ),
        (
            "for clients only",
            "localhost",
            |params| params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth],
            CertificateFault::Invalid,
        ),
    ];
    for (what, name, change, expected) in cases {
        let server = refused_by_client(authority.server(&[name], change));
        let refused = connect(&url(&server, "localhost", &authority.file()))
            .await
            .unwrap_err();
        assert_eq!(fault(&refused), expected, "{what}: {refused}");
        assert!(!refused.to_string().contains(PASSWORD));
        server.finish();
    }
}

#[tokio::test]
async fn a_certificate_of_an_unknown_issuer_is_refused() {
    // The same name for both authorities: the signature is what counts.
    let (trusted, other) = (Authority::new("authority"), Authority::new("authority"));
    let server = refused_by_client(other.server(&["localhost"], |_| {}));
    let refused = connect(&url(&server, "localhost", &trusted.file()))
        .await
        .unwrap_err();
    let fault = fault(&refused);
    // An authority of the same name whose key does not fit.
    assert!(
        matches!(
            fault,
            CertificateFault::UnknownIssuer | CertificateFault::Invalid
        ),
        "{refused:?}"
    );
    server.finish();

    let other = Authority::new("another authority");
    let server = refused_by_client(other.server(&["localhost"], |_| {}));
    let refused = connect(&url(&server, "localhost", &trusted.file()))
        .await
        .unwrap_err();
    assert_eq!(self::fault(&refused), CertificateFault::UnknownIssuer);
    assert!(refused.to_string().contains("sslrootcert"), "{refused}");
    server.finish();
}

/// Between the trusted authority and the server's certificate there may be
/// another: the server must send it.
#[tokio::test]
async fn a_chain_is_followed_to_the_trusted_authority() {
    let authority = Authority::new("the test authority");
    let (between, certificate) = authority.authority("between");
    let config = between.chain(&["localhost"], |_| {}, vec![certificate]);
    let server = serve(|peer| peer.over_tls(config).log_in());
    let conn = connect(&url(&server, "localhost", &authority.file())).await;
    assert!(conn.unwrap().is_tls());
    server.finish();

    // It does not, so nothing leads to the authority.
    let server = refused_by_client(between.server(&["localhost"], |_| {}));
    let refused = connect(&url(&server, "localhost", &authority.file()))
        .await
        .unwrap_err();
    assert_eq!(fault(&refused), CertificateFault::UnknownIssuer);
    server.finish();
}

/// The deadline holds while the server is asked for TLS, and in the
/// handshake.
#[tokio::test]
async fn a_server_that_is_silent_about_tls_ends_at_the_deadline() {
    let authority = Authority::new("the test authority");
    for answer in [&b""[..], b"S"] {
        let server = serve(move |mut peer| {
            peer.tls_request();
            peer.send(answer);
            let _ = peer.stream.read_to_end(&mut Vec::new());
        });
        let url = url(&server, "127.0.0.1", &authority.file());
        let connector = Connector::new(url.parse::<Settings>().unwrap()).unwrap();
        let limit = Deadline::after(Instant::now(), Duration::from_millis(500));
        let refused = connector.connect(limit).await.unwrap_err();
        let ConnectError::TimedOut { stage, .. } = refused else {
            panic!("{answer:?}: {refused:?}")
        };
        assert_eq!(stage, Stage::Tls);
        server.finish();
    }
}

#[tokio::test]
async fn a_server_without_tls_is_refused_and_the_way_out_is_named() {
    let authority = Authority::new("the test authority");
    let server = serve(|mut peer| {
        peer.tls_request();
        peer.send(b"N");
        peer.expect_end();
    });
    let refused = connect(&url(&server, "127.0.0.1", &authority.file()))
        .await
        .unwrap_err();
    assert!(matches!(refused, ConnectError::TlsRefused), "{refused:?}");
    assert!(refused.to_string().contains("sslmode=disable"), "{refused}");
    server.finish();
}

/// CVE-2021-23222: what arrives with the answer to the request for TLS was
/// not sent over TLS.
#[tokio::test]
async fn bytes_before_the_handshake_end_the_connection() {
    let authority = Authority::new("the test authority");
    let stuffed: [&[u8]; 3] = [b"S\0", b"SS", &[&b"S"[..], &authentication_ok()].concat()];
    for answer in stuffed {
        let answer = answer.to_vec();
        let server = serve(move |mut peer| {
            peer.tls_request();
            peer.send(&answer);
            peer.expect_end();
        });
        let refused = connect(&url(&server, "127.0.0.1", &authority.file()))
            .await
            .unwrap_err();
        assert!(
            matches!(refused, ConnectError::BytesBeforeTls),
            "{refused:?}"
        );
        server.finish();
    }
}

/// A server that has no process for the connection says so in place of the
/// answer. That is no attack, and what it says is not vouched for.
#[tokio::test]
async fn an_error_in_place_of_the_answer_is_not_shown() {
    let authority = Authority::new("the test authority");
    let server = serve(|mut peer| {
        peer.tls_request();
        peer.send(&error(b'E', "FATAL", "53300", "send it in the clear"));
        peer.expect_end();
    });
    let refused = connect(&url(&server, "127.0.0.1", &authority.file()))
        .await
        .unwrap_err();
    assert!(matches!(refused, ConnectError::Lost(_)), "{refused:?}");
    let text = refused.to_string();
    assert!(
        text.contains("whether it offers TLS") && !text.contains("clear"),
        "{text}"
    );
    server.finish();
}

/// The same bytes once the client has taken the answer and begun the
/// handshake: they are then a part of it, which they break.
#[tokio::test]
async fn bytes_put_into_the_handshake_break_it() {
    let authority = Authority::new("the test authority");
    let server = serve(move |mut peer| {
        peer.tls_request();
        peer.send(b"S");
        let mut hello = [0];
        peer.stream.read_exact(&mut hello).unwrap();
        assert_eq!(hello, [22], "a handshake record");
        peer.send(&authentication_ok());
        // Until the client gives up, so that it is these bytes that end it.
        let _ = peer.stream.read_to_end(&mut Vec::new());
    });
    let refused = connect(&url(&server, "127.0.0.1", &authority.file()))
        .await
        .unwrap_err();
    assert!(matches!(refused, ConnectError::Handshake(_)), "{refused:?}");
    assert!(!refused.to_string().contains("reset"), "{refused}");
    server.finish();
}

#[tokio::test]
async fn any_other_answer_to_the_request_for_tls_ends_the_connection() {
    let authority = Authority::new("the test authority");
    for answer in [&b"E"[..], b"s", b"\0", b""] {
        let server = serve(move |mut peer| {
            peer.tls_request();
            peer.send(answer);
        });
        let refused = connect(&url(&server, "127.0.0.1", &authority.file()))
            .await
            .unwrap_err();
        assert!(
            matches!(refused, ConnectError::Lost(_)),
            "{answer:?}: {refused:?}"
        );
        server.finish();
    }
}

/// With `sslmode=disable` the first message is the startup message.
#[tokio::test]
async fn only_disable_leaves_tls_out() {
    let server = serve(|mut peer: Peer<_>| peer.log_in());
    assert!(!connect(&server.url()).await.unwrap().is_tls());
    server.finish();
}

/// A cancel request is as protected as the connection it is for.
#[tokio::test]
async fn a_cancel_request_goes_over_tls_too() {
    use tokio::io::AsyncWriteExt;
    let authority = Authority::new("the test authority");
    let config = authority.server(&["localhost"], |_| {});
    let server = serve_all(move |listener| {
        let mut first = super::server::accept(listener).over_tls(Arc::clone(&config));
        first.log_in();
        let mut second = super::server::accept(listener).over_tls(config);
        assert_eq!(second.untyped()[..4], [4, 210, 22, 46]);
        assert_eq!(second.message(), None);
    });
    let settings: Settings = url(&server, "localhost", &authority.file())
        .parse()
        .unwrap();
    let connector = Connector::new(settings).unwrap();
    let conn = connector.connect(soon()).await.unwrap();
    let mut channel = connector.dial(conn.peer(), soon()).await.unwrap();
    assert!(channel.is_tls() && channel.is_protected());
    let request = conn.backend_key().unwrap().cancel_request();
    channel.write_all(&request).await.unwrap();
    channel.shutdown().await.unwrap();
    server.finish();
}

#[test]
fn a_file_of_roots_that_cannot_be_used_is_an_error() {
    let directory = tempfile::tempdir().unwrap();
    let write = |name: &str, content: &str| {
        let path = directory.path().join(name);
        std::fs::write(&path, content).unwrap();
        path
    };
    let secret = "a line that must not be shown";
    let broken = format!("-----BEGIN CERTIFICATE-----\n{secret}\n-----END CERTIFICATE-----\n");
    let open_end = "-----BEGIN CERTIFICATE-----\nAAAA\n";
    let no_certificate = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    let cases = [
        (directory.path().join("missing.pem"), false),
        (write("empty.pem", ""), true),
        (write("text.pem", secret), true),
        (write("broken.pem", &broken), false),
        (write("open.pem", open_end), false),
        (write("other.pem", no_certificate), false),
    ];
    for (path, empty) in cases {
        let url = format!(
            "postgresql://ada@localhost/app?sslrootcert={}",
            path.display()
        );
        let refused = Connector::new(url.parse().unwrap()).unwrap_err();
        let source = TrustSource::Parameter;
        match &refused {
            ConnectError::Trust(TrustError::Empty { source: named }) if empty => {
                assert_eq!(*named, source);
            }
            ConnectError::Trust(TrustError::Unreadable { source: named, .. }) if !empty => {
                assert_eq!(*named, source);
            }
            other => panic!("{}: {other:?}", path.display()),
        }
        let shown = format!("{refused} {refused:?}");
        assert!(shown.contains("sslrootcert") || shown.contains("Parameter"));
        assert!(!shown.contains(secret), "{shown}");
        // Not needed, so not read.
        let url = format!("{url}&sslmode=disable");
        Connector::new(url.parse().unwrap()).unwrap();
    }
}

/// `SSL_CERT_FILE` counts when the URL names no file, and only then. The
/// environment belongs to the process, so the test runs itself again with
/// the variable set.
#[test]
fn the_variable_names_the_roots_when_the_url_does_not() {
    const CHILD: &str = "RYO_TEST_TLS_CHILD";
    if let Ok(port) = std::env::var(CHILD) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let conn = runtime.block_on(connect(&format!("postgresql://ada@localhost:{port}/app")));
        assert!(conn.unwrap().is_tls());
        let url = "postgresql://ada@localhost/app?sslrootcert=missing.pem";
        let refused = Connector::new(url.parse().unwrap()).unwrap_err();
        assert!(matches!(refused, ConnectError::Trust(_)), "{refused:?}");
        return;
    }
    let authority = Authority::new("the test authority");
    let config = authority.server(&["localhost"], |_| {});
    let server = serve(move |peer| peer.over_tls(config).log_in());
    let name = "tls::the_variable_names_the_roots_when_the_url_does_not";
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env("SSL_CERT_FILE", authority.file())
        .env(CHILD, server.port.to_string())
        .output()
        .unwrap();
    let output = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && output.contains("1 passed"),
        "{output}"
    );
    server.finish();
}

/// `be` and the request for TLS agree with the protocol's documentation: the
/// code 80877103, which no version number can be.
#[test]
fn the_request_for_tls_is_the_documented_one() {
    assert_eq!(be(80_877_103), [4, 210, 22, 47]);
    assert_eq!(be(80_877_102), [4, 210, 22, 46]);
}
