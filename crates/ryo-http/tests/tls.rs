//! TLS termination: ALPN for `h2` and `http/1.1`, certificates chosen by
//! server name, reloading, and every way loading can fail. Certificates are
//! made by each test in a temporary directory.

mod serving;

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use ryo_http::tls::{
    CertificateFiles, Certificates, DEFAULT_HANDSHAKE_TIMEOUT, HandshakeError, Protocol,
    TlsAcceptor, TlsConfig, TlsConnection, TlsError, TlsVersion,
};
use serving::{
    TestPki, client_config, client_config_versions, local, served_certificate, tls_connect,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// The first certificate of a PEM file.
fn first_cert(path: &Path) -> CertificateDer<'static> {
    CertificateDer::pem_file_iter(path)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
}

/// Accepts one connection on `listener` and runs the handshake.
async fn accept_one(
    listener: &TcpListener,
    acceptor: &TlsAcceptor,
) -> Result<TlsConnection<TcpStream>, HandshakeError> {
    let (tcp, _) = listener.accept().await.unwrap();
    acceptor.accept(tcp).await
}

async fn bound() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    (listener, addr)
}

/// Handshakes with a client offering `alpn`; returns the server's view and
/// whether the client side completed.
async fn negotiate(
    acceptor: &TlsAcceptor,
    pki: &TestPki,
    alpn: &[&[u8]],
) -> (
    Result<TlsConnection<TcpStream>, HandshakeError>,
    Option<Vec<u8>>,
) {
    let (listener, addr) = bound().await;
    let config = client_config(pki.ca_der(), alpn);
    let client = tokio::task::spawn_local(async move {
        let stream = tls_connect(config, addr, "localhost").await.ok()?;
        let (_, conn) = stream.get_ref();
        Some(conn.alpn_protocol().map(<[u8]>::to_vec).unwrap_or_default())
    });
    let server = accept_one(&listener, acceptor).await;
    (server, client.await.unwrap())
}

fn localhost(pki: &mut TestPki) -> TlsConfig {
    TlsConfig::new(pki.issue("localhost", &["localhost"]))
}

#[test]
fn the_defaults() {
    let files = CertificateFiles::new("cert.pem", "key.pem");
    let config = TlsConfig::new(files.clone());
    assert_eq!(config.default, files);
    assert!(config.hosts.is_empty());
    assert_eq!(config.min_version, TlsVersion::Tls12);
    assert!(config.http2);
    assert_eq!(config.handshake_timeout, DEFAULT_HANDSHAKE_TIMEOUT);
    assert_eq!(DEFAULT_HANDSHAKE_TIMEOUT, Duration::from_secs(10));
    assert_eq!(Protocol::Http2.alpn(), b"h2");
    assert_eq!(Protocol::Http11.alpn(), b"http/1.1");
}

#[test]
fn a_client_offering_h2_gets_http2() {
    local(async {
        let mut pki = TestPki::new();
        let acceptor = TlsAcceptor::new(&localhost(&mut pki)).unwrap();
        let (server, client) = negotiate(&acceptor, &pki, &[b"h2", b"http/1.1"]).await;
        assert_eq!(server.unwrap().protocol, Protocol::Http2);
        assert_eq!(client.as_deref(), Some(&b"h2"[..]));
        // The server's preference wins over the client's order.
        let (server, client) = negotiate(&acceptor, &pki, &[b"http/1.1", b"h2"]).await;
        assert_eq!(server.unwrap().protocol, Protocol::Http2);
        assert_eq!(client.as_deref(), Some(&b"h2"[..]));
    });
}

#[test]
fn a_client_offering_http11_or_nothing_gets_http11() {
    local(async {
        let mut pki = TestPki::new();
        let acceptor = TlsAcceptor::new(&localhost(&mut pki)).unwrap();
        let (server, client) = negotiate(&acceptor, &pki, &[b"http/1.1"]).await;
        assert_eq!(server.unwrap().protocol, Protocol::Http11);
        assert_eq!(client.as_deref(), Some(&b"http/1.1"[..]));
        let (server, client) = negotiate(&acceptor, &pki, &[]).await;
        assert_eq!(server.unwrap().protocol, Protocol::Http11);
        assert_eq!(client.as_deref(), Some(&b""[..]), "no protocol was agreed");
    });
}

#[test]
fn a_client_offering_only_other_protocols_is_refused() {
    local(async {
        let mut pki = TestPki::new();
        let acceptor = TlsAcceptor::new(&localhost(&mut pki)).unwrap();
        let (server, client) = negotiate(&acceptor, &pki, &[b"spdy/3", b"h3"]).await;
        assert!(matches!(server, Err(HandshakeError::Io(_))), "{server:?}");
        assert_eq!(client, None);
    });
}

#[test]
fn h2_can_be_withdrawn() {
    local(async {
        let mut pki = TestPki::new();
        let mut config = localhost(&mut pki);
        config.http2 = false;
        let acceptor = TlsAcceptor::new(&config).unwrap();
        let (server, client) = negotiate(&acceptor, &pki, &[b"h2", b"http/1.1"]).await;
        assert_eq!(server.unwrap().protocol, Protocol::Http11);
        assert_eq!(client.as_deref(), Some(&b"http/1.1"[..]));
        let (server, client) = negotiate(&acceptor, &pki, &[b"h2"]).await;
        assert!(server.is_err());
        assert_eq!(client, None);
    });
}

#[test]
fn bytes_cross_the_terminated_connection_both_ways() {
    local(async {
        let mut pki = TestPki::new();
        let acceptor = TlsAcceptor::new(&localhost(&mut pki)).unwrap();
        let (listener, addr) = bound().await;
        let config = client_config(pki.ca_der(), &[b"http/1.1"]);
        let client = tokio::task::spawn_local(async move {
            let mut stream = tls_connect(config, addr, "localhost").await.unwrap();
            stream.write_all(b"ping").await.unwrap();
            let mut buf = [0u8; 4];
            stream.read_exact(&mut buf).await.unwrap();
            buf
        });
        let mut conn = accept_one(&listener, &acceptor).await.unwrap();
        let mut buf = [0u8; 4];
        conn.stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
        conn.stream.write_all(b"pong").await.unwrap();
        conn.stream.flush().await.unwrap();
        assert_eq!(&client.await.unwrap(), b"pong");
    });
}

/// A default certificate and two hosts: an exact one and a wildcard.
struct Hosts {
    pki: TestPki,
    config: TlsConfig,
    default: CertificateDer<'static>,
    api: CertificateDer<'static>,
    apps: CertificateDer<'static>,
}

fn hosts() -> Hosts {
    let mut pki = TestPki::new();
    let default = pki.issue(
        "default",
        &[
            "localhost",
            "deep.x.apps.example.test",
            "other.example.test",
        ],
    );
    let api = pki.issue("api", &["api.example.test"]);
    let apps = pki.issue("apps", &["*.apps.example.test"]);
    let mut config = TlsConfig::new(default.clone());
    config.hosts = vec![
        ("*.apps.example.test".to_owned(), apps.clone()),
        ("API.Example.Test.".to_owned(), api.clone()),
    ];
    Hosts {
        default: first_cert(&default.cert),
        api: first_cert(&api.cert),
        apps: first_cert(&apps.cert),
        pki,
        config,
    }
}

#[test]
fn the_certificate_is_chosen_by_server_name() {
    let h = hosts();
    let certs = Certificates::load(&h.config).unwrap();
    let pick = |name: Option<&str>| certs.chain_for(name)[0].clone();
    assert_eq!(pick(None), h.default);
    assert_eq!(pick(Some("api.example.test")), h.api);
    assert_eq!(pick(Some("API.EXAMPLE.TEST")), h.api, "without case");
    assert_eq!(
        pick(Some("api.example.test.")),
        h.api,
        "without a trailing dot"
    );
    assert_eq!(pick(Some("x.apps.example.test")), h.apps);
    assert_eq!(pick(Some("X.Apps.Example.Test")), h.apps);
    // A wildcard covers exactly one label.
    assert_eq!(pick(Some("apps.example.test")), h.default);
    assert_eq!(pick(Some("deep.x.apps.example.test")), h.default);
    assert_eq!(pick(Some("other.example.test")), h.default);
    assert_eq!(pick(Some("example.test")), h.default);
}

#[test]
fn a_handshake_serves_the_certificate_its_server_name_chose() {
    local(async {
        let h = hosts();
        let acceptor = TlsAcceptor::new(&h.config).unwrap();
        let config = client_config(h.pki.ca_der(), &[b"h2"]);
        for (name, expected) in [
            ("api.example.test", &h.api),
            ("x.apps.example.test", &h.apps),
            ("deep.x.apps.example.test", &h.default),
            ("other.example.test", &h.default),
            ("localhost", &h.default),
        ] {
            let (listener, addr) = bound().await;
            let config = config.clone();
            let client = tokio::task::spawn_local(async move {
                let stream = tls_connect(config, addr, name).await.unwrap();
                served_certificate(&stream)
            });
            let conn = accept_one(&listener, &acceptor).await.unwrap();
            assert_eq!(conn.server_name.as_deref(), Some(name));
            assert_eq!(&client.await.unwrap(), expected, "{name}");
        }
    });
}

#[test]
fn a_client_that_sends_no_server_name_gets_the_default() {
    local(async {
        let mut pki = TestPki::new();
        let files = pki.issue("by address", &["127.0.0.1"]);
        let acceptor = TlsAcceptor::new(&TlsConfig::new(files.clone())).unwrap();
        let (listener, addr) = bound().await;
        let config = client_config(pki.ca_der(), &[]);
        // A client reaching the server by address sends no SNI (RFC 6066 §3).
        let client = tokio::task::spawn_local(async move {
            let stream = tls_connect(config, addr, "127.0.0.1").await.unwrap();
            served_certificate(&stream)
        });
        let conn = accept_one(&listener, &acceptor).await.unwrap();
        assert_eq!(conn.server_name, None);
        assert_eq!(client.await.unwrap(), first_cert(&files.cert));
    });
}

#[test]
fn a_reload_replaces_the_certificates_for_the_next_handshake() {
    local(async {
        let pki = TestPki::new();
        let (cert_a, key_a) = pki.issue_pem("first", &["localhost"]);
        let cert = pki.write("server.pem", &cert_a);
        let key = pki.write("server.key", &key_a);
        let acceptor =
            TlsAcceptor::new(&TlsConfig::new(CertificateFiles::new(&cert, &key))).unwrap();
        let certs = acceptor.certificates().clone();
        assert_eq!(certs.generation(), 0);
        let first = first_cert(&cert);

        let config = client_config(pki.ca_der(), &[]);
        let handshake = |config| {
            let acceptor = acceptor.clone();
            async move {
                let (listener, addr) = bound().await;
                let client = tokio::task::spawn_local(async move {
                    served_certificate(&tls_connect(config, addr, "localhost").await.unwrap())
                });
                accept_one(&listener, &acceptor).await.unwrap();
                client.await.unwrap()
            }
        };
        assert_eq!(handshake(config.clone()).await, first);

        let (cert_b, key_b) = pki.issue_pem("second", &["localhost"]);
        pki.write("server.pem", &cert_b);
        pki.write("server.key", &key_b);
        // Nothing changes until a reload is asked for.
        assert_eq!(handshake(config.clone()).await, first);
        certs.reload().unwrap();
        assert_eq!(certs.generation(), 1);
        let second = first_cert(&cert);
        assert_ne!(second, first);
        assert_eq!(handshake(config.clone()).await, second);
    });
}

/// Two reloads at once. The first is held while it reads the old
/// certificate, whose file is a pipe the test fills later; the certificate
/// is then renewed (for the same key) and the second reload asked for. The
/// renewed certificate must be the one left in place.
#[test]
fn a_reload_that_read_older_files_does_not_replace_a_newer_set() {
    let mut pki = TestPki::new();
    let files = pki.issue("old", &["localhost"]);
    let old = std::fs::read(&files.cert).unwrap();
    let renewed = pki.renew("new", &["localhost"], &files.key);
    let certs = Certificates::load(&TlsConfig::new(files.clone())).unwrap();

    std::fs::remove_file(&files.cert).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(&files.cert)
        .status()
        .expect("mkfifo, a POSIX utility");
    assert!(made.success());
    let reload = || {
        let certs = certs.clone();
        std::thread::spawn(move || certs.reload())
    };
    let first = reload();
    // Opening a pipe to write waits until its reader has opened it.
    let mut pipe = std::fs::OpenOptions::new()
        .write(true)
        .open(&files.cert)
        .unwrap();
    std::fs::rename(&renewed, &files.cert).unwrap();
    let second = reload();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(certs.generation(), 0, "the second waits for the first");
    // Handshakes do not wait meanwhile.
    assert_eq!(certs.chain_for(None).len(), 1);

    std::io::Write::write_all(&mut pipe, &old).unwrap();
    drop(pipe);
    first.join().unwrap().unwrap();
    second.join().unwrap().unwrap();
    assert_eq!(certs.generation(), 2);
    assert_eq!(certs.chain_for(None)[0], first_cert(&files.cert));
}

#[test]
fn a_failed_reload_keeps_every_certificate_as_it_was() {
    let h = hosts();
    let certs = Certificates::load(&h.config).unwrap();
    // The exact host's renewal is half written: its key belongs to another
    // certificate.
    let api_files = &h.config.hosts[1].1;
    let (_, other_key) = h.pki.issue_pem("other", &["api.example.test"]);
    std::fs::write(&api_files.key, other_key).unwrap();
    // The default's renewal is complete and valid.
    let (new_default, new_key) = h.pki.issue_pem("renewed", &["localhost"]);
    std::fs::write(&h.config.default.cert, new_default).unwrap();
    std::fs::write(&h.config.default.key, new_key).unwrap();

    let err = certs.reload().unwrap_err();
    assert!(matches!(err, TlsError::KeyMismatch { .. }), "{err}");
    assert_eq!(certs.generation(), 0);
    assert_eq!(
        certs.chain_for(None)[0],
        h.default,
        "the valid part was not applied"
    );
    assert_eq!(certs.chain_for(Some("api.example.test"))[0], h.api);
    assert_eq!(certs.chain_for(Some("x.apps.example.test"))[0], h.apps);
}

#[test]
fn a_key_that_is_not_the_certificates_is_refused() {
    let mut pki = TestPki::new();
    let a = pki.issue("a", &["localhost"]);
    let b = pki.issue("b", &["localhost"]);
    let mixed = CertificateFiles::new(&a.cert, &b.key);
    match Certificates::load(&TlsConfig::new(mixed)) {
        Err(TlsError::KeyMismatch { cert, key }) => {
            assert_eq!(cert, a.cert);
            assert_eq!(key, b.key);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_missing_file_is_reported_with_its_path() {
    let mut pki = TestPki::new();
    let good = pki.issue("a", &["localhost"]);
    let missing = pki.dir().join("absent.pem");
    for files in [
        CertificateFiles::new(&missing, &good.key),
        CertificateFiles::new(&good.cert, &missing),
    ] {
        match TlsAcceptor::new(&TlsConfig::new(files)) {
            Err(TlsError::Read { path, source }) => {
                assert_eq!(path, missing);
                assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_file_without_what_it_should_hold_is_named() {
    let mut pki = TestPki::new();
    let good = pki.issue("a", &["localhost"]);
    let empty = pki.write("empty.pem", "");
    let key_text = std::fs::read_to_string(&good.key).unwrap();
    let cert_text = std::fs::read_to_string(&good.cert).unwrap();
    let only_key = pki.write("only-key.pem", &key_text);
    let only_cert = pki.write("only-cert.pem", &cert_text);

    for cert in [&empty, &only_key] {
        match Certificates::load(&TlsConfig::new(CertificateFiles::new(cert, &good.key))) {
            Err(TlsError::NoCertificate { path }) => assert_eq!(&path, cert),
            other => panic!("{other:?}"),
        }
    }
    for key in [&empty, &only_cert] {
        match Certificates::load(&TlsConfig::new(CertificateFiles::new(&good.cert, key))) {
            Err(TlsError::NoPrivateKey { path }) => assert_eq!(&path, key),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_damaged_pem_file_is_refused() {
    let mut pki = TestPki::new();
    let good = pki.issue("a", &["localhost"]);
    let damaged = pki.write(
        "damaged.pem",
        "-----BEGIN CERTIFICATE-----\nnot base64 at all!\n-----END CERTIFICATE-----\n",
    );
    match Certificates::load(&TlsConfig::new(CertificateFiles::new(&damaged, &good.key))) {
        Err(e @ TlsError::Pem { .. }) => {
            assert!(e.to_string().contains("damaged.pem"), "{e}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_host_name_must_be_a_dns_name() {
    let mut pki = TestPki::new();
    let files = pki.issue("a", &["localhost"]);
    for bad in [
        "",
        "*.com",
        "*",
        "a.*.example.test",
        "under_score.example.test",
        "-lead.example.test",
        "trail-.example.test",
        "two..dots.example.test",
        "127.0.0.1",
        "::1",
        "café.example.test",
    ] {
        let mut config = TlsConfig::new(files.clone());
        config.hosts = vec![(bad.to_owned(), files.clone())];
        match Certificates::load(&config) {
            Err(TlsError::Host { name, .. }) => assert_eq!(name, bad),
            other => panic!("{bad:?}: {other:?}"),
        }
    }
    let long_label = format!("{}.example.test", "a".repeat(64));
    let mut config = TlsConfig::new(files.clone());
    config.hosts = vec![(long_label, files.clone())];
    assert!(matches!(
        Certificates::load(&config),
        Err(TlsError::Host { .. })
    ));
}

#[test]
fn the_same_host_twice_is_refused() {
    let mut pki = TestPki::new();
    let files = pki.issue("a", &["localhost"]);
    let mut config = TlsConfig::new(files.clone());
    config.hosts = vec![
        ("api.example.test".to_owned(), files.clone()),
        ("API.example.test.".to_owned(), files.clone()),
    ];
    match Certificates::load(&config) {
        Err(TlsError::DuplicateHost { name }) => assert_eq!(name, "api.example.test"),
        other => panic!("{other:?}"),
    }
    config.hosts = vec![
        ("*.example.test".to_owned(), files.clone()),
        ("*.EXAMPLE.test".to_owned(), files.clone()),
    ];
    match Certificates::load(&config) {
        Err(TlsError::DuplicateHost { name }) => assert_eq!(name, "*.example.test"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_client_that_sends_nothing_times_out() {
    local(async {
        let mut pki = TestPki::new();
        let mut config = localhost(&mut pki);
        config.handshake_timeout = Duration::from_millis(100);
        let acceptor = TlsAcceptor::new(&config).unwrap();
        let (listener, addr) = bound().await;
        let _silent = TcpStream::connect(addr).await.unwrap();
        let started = std::time::Instant::now();
        let result = accept_one(&listener, &acceptor).await;
        assert!(matches!(result, Err(HandshakeError::Timeout)), "{result:?}");
        assert!(started.elapsed() >= Duration::from_millis(100));
        assert!(started.elapsed() < Duration::from_secs(5));
    });
}

#[test]
fn a_tls13_minimum_refuses_a_tls12_client() {
    local(async {
        let mut pki = TestPki::new();
        let mut config = localhost(&mut pki);
        config.min_version = TlsVersion::Tls13;
        let acceptor = TlsAcceptor::new(&config).unwrap();

        let (listener, addr) = bound().await;
        let old = client_config_versions(pki.ca_der(), &[], &[&rustls::version::TLS12]);
        let client =
            tokio::task::spawn_local(
                async move { tls_connect(old, addr, "localhost").await.is_ok() },
            );
        assert!(accept_one(&listener, &acceptor).await.is_err());
        assert!(!client.await.unwrap());

        let (listener, addr) = bound().await;
        let new = client_config_versions(pki.ca_der(), &[], &[&rustls::version::TLS13]);
        let client =
            tokio::task::spawn_local(
                async move { tls_connect(new, addr, "localhost").await.is_ok() },
            );
        assert!(accept_one(&listener, &acceptor).await.is_ok());
        assert!(client.await.unwrap());
    });
}

#[test]
fn a_tls12_client_is_served_by_default() {
    local(async {
        let mut pki = TestPki::new();
        let acceptor = TlsAcceptor::new(&localhost(&mut pki)).unwrap();
        let (listener, addr) = bound().await;
        let old = client_config_versions(pki.ca_der(), &[b"h2"], &[&rustls::version::TLS12]);
        let client = tokio::task::spawn_local(async move {
            let s = tls_connect(old, addr, "localhost").await.unwrap();
            s.get_ref().1.protocol_version()
        });
        let conn = accept_one(&listener, &acceptor).await.unwrap();
        assert_eq!(conn.protocol, Protocol::Http2);
        assert_eq!(
            client.await.unwrap(),
            Some(rustls::ProtocolVersion::TLSv1_2)
        );
    });
}

#[test]
fn the_acceptor_is_shared_across_threads() {
    fn shared<T: Send + Sync + Clone>() {}
    shared::<TlsAcceptor>();
    shared::<Certificates>();
}

#[test]
fn debug_output_names_files_but_never_holds_a_key() {
    let mut pki = TestPki::new();
    let files = pki.issue("a", &["localhost"]);
    let acceptor = TlsAcceptor::new(&TlsConfig::new(files)).unwrap();
    let text = format!("{acceptor:?}");
    assert!(text.contains("key-1.pem"), "{text}");
    assert!(!text.contains("PRIVATE KEY"), "{text}");
}
