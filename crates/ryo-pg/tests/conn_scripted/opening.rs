//! Opening a connection: startup, authentication, deadlines.

use std::io::Write;
use std::time::{Duration, Instant};

use ryo_pg::api::{Deadline, ErrorKind, TxStatus};
use ryo_pg::conn::{
    ConnectError, Connector, MAX_SCRAM_ITERATIONS, Peer as Address, Settings, Stage,
};

use super::server::{
    KEY, PASSWORD, REPORTED, authentication_ok, be, error, greeting, message, parameter, ready,
    request, serve, serve_all, session, verifier,
};
use super::{connect, open, soon};

#[tokio::test]
async fn the_startup_message_asks_for_what_the_rules_need_and_nothing_else() {
    let server = serve(|mut peer| {
        let asked: Vec<_> = peer.startup().into_iter().collect();
        let expected = [
            ("TimeZone", "UTC"),
            ("application_name", "ledger & co"),
            ("client_encoding", "UTF8"),
            ("database", "app"),
            ("user", "ada"),
        ];
        let expected = expected.map(|(name, value)| (name.to_owned(), value.to_owned()));
        assert_eq!(asked, expected);
        peer.send(&greeting());
        peer.expect_end();
    });
    let url = server.url_with("sslmode=disable&application_name=ledger%20%26%20co");
    let conn = connect(&url).await.unwrap();
    assert_eq!(conn.status(), TxStatus::Idle);
    assert!(!conn.is_broken() && !conn.is_tls());
    assert_eq!(conn.server_version(), Some("17.4 (scripted)"));
    assert_eq!(conn.backend_key().unwrap().process_id(), KEY.0);
    assert!(matches!(conn.peer(), Address::Tcp(address) if address.port() == server.port));
    // The secret of the session is not in any output; the process is.
    let shown = format!("{conn:?}");
    assert!(
        shown.contains("4711") && !shown.contains(&KEY.1.to_string()),
        "{shown}"
    );
    drop(conn);
    server.finish();
}

#[tokio::test]
async fn a_url_without_a_database_leaves_it_to_the_server() {
    let server = serve(|mut peer| {
        let asked = peer.startup();
        assert!(!asked.contains_key("database"), "{asked:?}");
        assert!(!asked.contains_key("application_name"), "{asked:?}");
        peer.send(&greeting());
    });
    let url = format!("postgres://ada@127.0.0.1:{}?sslmode=disable", server.port);
    connect(&url).await.unwrap();
    server.finish();
}

#[tokio::test]
async fn scram_proves_both_sides() {
    let server = serve(|mut peer| {
        peer.startup();
        peer.scram("4096", verifier);
        peer.send(&greeting());
        peer.expect_end();
    });
    drop(open(&server).await);
    server.finish();
}

/// What a client answers to a server that is not the one it claims to be.
#[tokio::test]
async fn a_server_that_does_not_know_the_password_is_refused() {
    type Last = fn(&[u8]) -> Vec<u8>;
    let wrong: [(&str, Last); 4] = [
        ("one bit", |signature| {
            let mut signature = signature.to_vec();
            signature[31] ^= 1;
            verifier(&signature)
        }),
        ("another length", |signature| verifier(&signature[..31])),
        ("none", |_| verifier(&[])),
        ("no form", |_| b"v".to_vec()),
    ];
    for (what, last) in wrong {
        let server = serve(move |mut peer| {
            peer.startup();
            peer.scram("4096", last);
            peer.send(&greeting());
            peer.expect_end();
        });
        let refused = connect(&server.url()).await.unwrap_err();
        assert!(
            matches!(refused, ConnectError::ServerNotProven),
            "{what}: {refused:?}"
        );
        server.finish();
    }
}

#[tokio::test]
async fn authentication_ok_in_the_middle_of_scram_is_not_believed() {
    // In place of the challenge, and in place of the signature.
    let server = serve(|mut peer| {
        peer.startup();
        peer.scram_first();
        peer.send(&greeting());
        peer.expect_end();
    });
    let refused = connect(&server.url()).await.unwrap_err();
    assert!(
        matches!(refused, ConnectError::ServerNotProven),
        "{refused:?}"
    );
    server.finish();

    let server = serve(|mut peer| {
        peer.startup();
        let (_, nonce) = peer.scram_first();
        let challenge = format!("r={nonce}x,s=c2FsdA==,i=4096");
        peer.send(&request(11, challenge.as_bytes()));
        peer.expect(b'p');
        peer.send(&greeting());
        peer.expect_end();
    });
    let refused = connect(&server.url()).await.unwrap_err();
    assert!(
        matches!(refused, ConnectError::ServerNotProven),
        "{refused:?}"
    );
    server.finish();
}

#[tokio::test]
async fn the_iterations_a_server_may_ask_for_are_bounded() {
    let too_many = (MAX_SCRAM_ITERATIONS + 1).to_string();
    let counts = [
        (too_many.as_str(), Some(MAX_SCRAM_ITERATIONS + 1)),
        ("4294967295", Some(u32::MAX)),
        ("4294967296", None),
        ("99999999999999999999999999", None),
        ("0", Some(0)),
    ];
    for (iterations, expected) in counts {
        let asked = iterations.to_owned();
        let server = serve(move |mut peer| {
            peer.startup();
            let (_, nonce) = peer.scram_first();
            let challenge = format!("r={nonce}x,s=c2FsdA==,i={asked}");
            peer.send(&request(11, challenge.as_bytes()));
            peer.expect_end();
        });
        let start = Instant::now();
        let refused = connect(&server.url()).await.unwrap_err();
        let ConnectError::ScramIterations { count } = refused else {
            panic!("{iterations}: {refused:?}")
        };
        assert_eq!(count, expected);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "nothing was hashed"
        );
        server.finish();
    }
}

#[tokio::test]
async fn a_small_count_of_iterations_is_answered() {
    for iterations in [1, 2] {
        let server = serve(move |mut peer| {
            peer.startup();
            peer.scram(&iterations.to_string(), verifier);
            peer.send(&greeting());
        });
        drop(open(&server).await);
        server.finish();
    }
}

/// A password is prepared as the server prepared it when it was set: by
/// SASLprep (RFC 4013, whose examples these are). One that cannot be prepared
/// is taken as it is.
#[tokio::test]
async fn a_password_is_prepared_for_scram() {
    let passwords: [(&str, &[u8]); 9] = [
        ("I%C2%ADX", b"IX"),
        ("user", b"user"),
        ("USER", b"USER"),
        ("%C2%AA", b"a"),
        ("%E2%85%A8", b"IX"),
        ("a%C2%A0b", b"a b"),
        // A control character, text in both directions, and no UTF-8.
        ("%07", b"\x07"),
        ("%D8%A71", b"\xD8\xA71"),
        ("%FF%C2", b"\xFF\xC2"),
    ];
    for (given, prepared) in passwords {
        let server = serve(move |mut peer| {
            peer.startup();
            peer.scram_of(prepared, "4096", verifier);
            peer.send(&greeting());
        });
        let port = server.port;
        let url = format!("postgresql://ada:{given}@127.0.0.1:{port}/app?sslmode=disable");
        connect(&url).await.expect(given);
        server.finish();
    }
}

#[tokio::test]
async fn a_malformed_scram_challenge_is_an_error() {
    let challenges = [
        "",
        "r=",
        "r=another,s=c2FsdA==,i=4096",
        "r=NONCEx,s=!!!,i=4096",
        "r=NONCEx,s=c2FsdA==",
        "r=NONCEx,s=c2FsdA==,i=",
        "r=NONCEx,s=c2FsdA==,i=-1",
        "r=NONCEx,s=c2FsdA==,i=4096x",
        "m=mandatory,r=NONCEx,s=c2FsdA==,i=4096",
    ];
    for challenge in challenges {
        let server = serve(move |mut peer| {
            peer.startup();
            let (_, nonce) = peer.scram_first();
            let challenge = challenge.replace("NONCE", &nonce);
            peer.send(&request(11, challenge.as_bytes()));
            peer.expect_end();
        });
        let refused = connect(&server.url()).await.unwrap_err();
        assert!(
            matches!(refused, ConnectError::Scram(_)),
            "{challenge}: {refused:?}"
        );
        server.finish();
    }
}

#[tokio::test]
async fn a_scram_error_of_the_server_is_reported() {
    let server = serve(|mut peer| {
        peer.startup();
        peer.scram("4096", |_| b"e=other-error".to_vec());
        peer.expect_end();
    });
    let refused = connect(&server.url()).await.unwrap_err();
    assert!(
        matches!(&refused, ConnectError::Scram(reason) if &**reason == "other-error"),
        "{refused:?}"
    );
    server.finish();
}

/// Cleartext (3) and MD5 (5) passwords: not one byte of them goes over TCP
/// without TLS, not even to a server on the same machine.
#[tokio::test]
async fn a_readable_password_is_not_sent_over_plain_tcp() {
    for (asked, method) in [(request(3, &[]), "cleartext"), (request(5, b"salt"), "MD5")] {
        let server = serve(move |mut peer| {
            peer.startup();
            peer.send(&asked);
            peer.expect_end();
        });
        let refused = connect(&server.url()).await.unwrap_err();
        let ConnectError::UnprotectedPassword { method: named } = &refused else {
            panic!("{refused:?}")
        };
        assert_eq!(*named, method);
        assert!(!refused.to_string().contains(PASSWORD));
        server.finish();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_readable_password_is_sent_over_a_unix_socket() {
    use super::server::serve_socket;
    // From the documentation of the MD5 method:
    // "md5" + md5(md5(password + user) + salt).
    let md5 = "md560d71cd0994028b2523c1b3fe4a04a65";
    for (asked, expected) in [(request(3, &[]), PASSWORD), (request(5, b"salt"), md5)] {
        let directory = tempfile::tempdir().unwrap();
        let server = serve_socket(directory.path(), move |mut peer| {
            peer.startup();
            peer.send(&asked);
            let password = peer.expect(b'p');
            assert_eq!(password, [expected.as_bytes(), b"\0"].concat());
            peer.send(&greeting());
        });
        let path = directory.path().to_str().unwrap();
        // `sslmode` has no meaning here, and the default does not ask for TLS.
        let url = format!("postgresql://ada:{PASSWORD}@/app?host={path}");
        let conn = connect(&url).await.unwrap();
        let socket = directory.path().join(".s.PGSQL.5432");
        assert_eq!(*conn.peer(), Address::Socket(socket));
        server.finish();
    }
}

#[tokio::test]
async fn without_a_password_the_opening_ends_when_one_is_asked_for() {
    for scram in [false, true] {
        let server = serve(move |mut peer| {
            peer.startup();
            peer.send(&match scram {
                true => request(10, b"SCRAM-SHA-256\0\0"),
                false => request(3, &[]),
            });
            peer.expect_end();
        });
        let url = format!(
            "postgresql://ada@127.0.0.1:{}/app?sslmode=disable",
            server.port
        );
        let refused = connect(&url).await.unwrap_err();
        match refused {
            ConnectError::NoPassword if scram => {}
            // Whether there is one is nobody's business either.
            ConnectError::UnprotectedPassword { .. } if !scram => {}
            other => panic!("{other:?}"),
        }
        server.finish();
    }
}

#[tokio::test]
async fn other_methods_are_named_and_refused() {
    let methods = [
        (request(2, &[]), "Kerberos"),
        (request(7, &[]), "GSSAPI"),
        (request(9, &[]), "SSPI"),
        (request(99, &[]), "99"),
        (
            request(10, b"SCRAM-SHA-256-PLUS\0OAUTHBEARER\0\0"),
            "OAUTHBEARER",
        ),
    ];
    for (asked, name) in methods {
        let server = serve(move |mut peer| {
            peer.startup();
            peer.send(&asked);
            peer.expect_end();
        });
        let refused = connect(&server.url()).await.unwrap_err();
        let ConnectError::UnsupportedAuthentication { method } = &refused else {
            panic!("{refused:?}")
        };
        assert!(method.contains(name), "{method}");
        server.finish();
    }
}

#[tokio::test]
async fn a_refusal_carries_the_servers_error() {
    let server = serve(|mut peer| {
        peer.startup();
        let text = r#"database "app" does not exist"#;
        peer.send(&error(b'E', "FATAL", "3D000", text));
    });
    let refused = connect(&server.url()).await.unwrap_err();
    let ConnectError::Refused(error) = refused else {
        panic!("{refused:?}")
    };
    assert_eq!(error.code().unwrap().as_str(), "3D000");
    assert!(error.message().contains("does not exist"));
    server.finish();
}

/// A pooler that does not know a startup setting refuses it like this.
#[tokio::test]
async fn a_refusal_from_a_pooler_is_a_refusal_too() {
    let server = serve(|mut peer| {
        peer.startup();
        let text = "unsupported startup parameter: TimeZone";
        peer.send(&error(b'E', "FATAL", "08P01", text));
    });
    let refused = connect(&server.url()).await.unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("unsupported startup parameter")
    );
    server.finish();
}

#[tokio::test]
async fn every_setting_the_rules_rely_on_is_checked() {
    for (name, wrong) in [
        ("client_encoding", "LATIN1"),
        ("server_encoding", "SQL_ASCII"),
        ("TimeZone", "Europe/Paris"),
        ("integer_datetimes", "off"),
        ("standard_conforming_strings", "off"),
    ] {
        for reported in [Some(wrong), None] {
            let server = serve(move |mut peer| {
                peer.startup();
                peer.send(&authentication_ok());
                for (other, value) in REPORTED {
                    if other != name {
                        peer.send(&parameter(other, value));
                    } else if let Some(wrong) = reported {
                        peer.send(&parameter(name, wrong));
                    }
                }
                peer.send(&ready(b'I'));
            });
            let refused = connect(&server.url()).await.unwrap_err();
            let ConnectError::Setting(mismatch) = &refused else {
                panic!("{refused:?}")
            };
            assert_eq!(mismatch.name(), name);
            assert_eq!(mismatch.found(), reported);
            assert!(refused.to_string().contains(name));
            server.finish();
        }
    }
}

#[tokio::test]
async fn what_has_no_place_in_a_login_ends_it() {
    let scripts: Vec<(&str, Vec<u8>)> = vec![
        ("a row", message(b'D', &[0, 0])),
        ("a session before authentication", session()),
        ("a key before authentication", message(b'K', &[0; 8])),
        (
            "a short key",
            [authentication_ok(), message(b'K', &[0; 7])].concat(),
        ),
        (
            "a long key",
            [authentication_ok(), message(b'K', &[0; 9])].concat(),
        ),
        (
            "a second authentication",
            [authentication_ok(), authentication_ok()].concat(),
        ),
        (
            "a password after all",
            [authentication_ok(), request(3, &[])].concat(),
        ),
        (
            "a session in a transaction",
            [authentication_ok(), ready(b'T')].concat(),
        ),
        ("a SCRAM challenge first", request(11, b"r=x")),
        ("a SCRAM end first", request(12, b"v=x")),
        (
            "an authentication without a code",
            message(b'R', &[0, 0, 0]),
        ),
        ("more after AuthenticationOk", request(0, &[0])),
        ("an unknown message", message(b'x', &[])),
        ("a message longer than any of a login", {
            let mut long = message(b'S', &[b'x'; 40_000]);
            long.truncate(100);
            long
        }),
    ];
    for (what, script) in scripts {
        let server = serve(move |mut peer| {
            peer.startup();
            peer.send(&script);
            peer.expect_end();
        });
        let refused = connect(&server.url()).await.unwrap_err();
        assert!(
            matches!(&refused, ConnectError::Lost(why) if why.contains("protocol violation")),
            "{what}: {refused:?}"
        );
        server.finish();
    }
}

#[tokio::test]
async fn an_opening_ends_at_every_byte_the_server_stops_at() {
    let whole = greeting();
    let len = whole.len();
    let server = serve_all(move |listener| {
        for end in 0..len {
            let mut peer = super::server::accept(listener);
            peer.startup();
            peer.send(&whole[..end]);
        }
    });
    for end in 0..len {
        let refused = connect(&server.url()).await.unwrap_err();
        assert!(
            matches!(refused, ConnectError::Lost(_)),
            "{end}: {refused:?}"
        );
        assert_eq!(refused.into_db_error().kind(), ErrorKind::ConnectionLost);
    }
    server.finish();
}

#[tokio::test]
async fn the_deadline_covers_what_follows_the_login() {
    // The server lets the client in and then says nothing.
    let server = serve(|mut peer| {
        peer.startup();
        peer.send(&authentication_ok());
        peer.expect_end();
    });
    let start = Instant::now();
    let url = server.url_with("sslmode=disable&connect_timeout=1");
    let refused = connect(&url).await.unwrap_err();
    let waited = start.elapsed();
    let ConnectError::TimedOut { stage, after } = &refused else {
        panic!("{refused:?}")
    };
    assert_eq!(*stage, Stage::Startup);
    assert_eq!(*after, Duration::from_secs(1));
    assert!(
        waited >= *after && waited < Duration::from_secs(5),
        "{waited:?}"
    );
    assert!(refused.to_string().contains("1.0 s"), "{refused}");
    server.finish();

    // The caller's deadline comes first.
    let server = serve(|mut peer| {
        peer.startup();
        peer.expect_end();
    });
    let connector = Connector::new(server.url().parse::<Settings>().unwrap()).unwrap();
    let start = Instant::now();
    let deadline = Deadline::after(start, Duration::from_millis(100));
    let refused = connector.connect(deadline).await.unwrap_err();
    assert!(
        matches!(refused, ConnectError::TimedOut { .. }),
        "{refused:?}"
    );
    assert!(start.elapsed() < Duration::from_secs(5));
    server.finish();

    // A deadline that has passed opens nothing.
    let server = serve_all(|_| {});
    let connector = Connector::new(server.url().parse::<Settings>().unwrap()).unwrap();
    let refused = connector.connect(Deadline::at(start)).await.unwrap_err();
    assert!(
        matches!(refused, ConnectError::TimedOut { .. }),
        "{refused:?}"
    );
    server.finish();
}

/// The time that `url` is given, and the stage it ran out in.
async fn timed_out(url: &str, time: Duration) -> Stage {
    let connector = Connector::new(url.parse::<Settings>().unwrap()).unwrap();
    let start = Instant::now();
    let refused = connector.connect(Deadline::after(start, time)).await;
    let waited = start.elapsed();
    let ConnectError::TimedOut { stage, .. } = refused.unwrap_err() else {
        panic!("not the deadline")
    };
    assert!(waited >= time && waited < time + Duration::from_secs(5));
    stage
}

/// A server that sends one byte at a time always has something new to say.
/// That does not move the deadline, which is for all of it.
#[tokio::test]
async fn a_slow_login_ends_at_the_deadline() {
    let server = serve(|mut peer| {
        peer.startup();
        for byte in greeting() {
            std::thread::sleep(Duration::from_millis(20));
            if peer.stream.write_all(&[byte]).is_err() {
                return;
            }
        }
        panic!("the client waited for all of it");
    });
    let stage = timed_out(&server.url(), Duration::from_millis(500)).await;
    assert_eq!(stage, Stage::Startup);
    server.finish();
}

/// An address that takes no connection and refuses none: the queue of its
/// listener is full.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn an_address_that_is_silent_ends_at_the_deadline() {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = socket.listen(0).unwrap();
    let address = listener.local_addr().unwrap();
    let mut queue = Vec::new();
    let patience = Duration::from_millis(300);
    while let Ok(stream) =
        tokio::time::timeout(patience, tokio::net::TcpStream::connect(address)).await
    {
        queue.push(stream.unwrap());
    }
    let url = format!(
        "postgresql://ada@127.0.0.1:{}/app?sslmode=disable",
        address.port()
    );
    let stage = timed_out(&url, Duration::from_millis(500)).await;
    assert_eq!(stage, Stage::Connecting);
}

#[tokio::test]
async fn an_address_without_a_server_is_named() {
    let server = serve_all(|_| {});
    let (url, port) = (server.url(), server.port);
    server.finish();
    let refused = connect(&url).await.unwrap_err();
    let ConnectError::Unreachable { error, .. } = &refused else {
        panic!("{refused:?}")
    };
    assert_eq!(error.kind(), std::io::ErrorKind::ConnectionRefused);
    let text = refused.to_string();
    assert!(
        text.contains(&format!("127.0.0.1:{port}")) && !text.contains(PASSWORD),
        "{text}"
    );

    let directory = tempfile::tempdir().unwrap();
    let url = format!("postgresql://ada@/app?host={}", directory.path().display());
    let refused = connect(&url).await.unwrap_err();
    assert!(
        matches!(refused, ConnectError::Unreachable { .. }),
        "{refused:?}"
    );
    assert!(refused.to_string().contains(".s.PGSQL.5432"), "{refused}");
}

/// A host name with several addresses: the listener has only the IPv4 one,
/// and `localhost` may give the IPv6 one first.
#[tokio::test]
async fn every_address_of_a_host_is_tried() {
    let server = serve(|mut peer| peer.log_in());
    let url = format!(
        "postgresql://ada@localhost:{}/app?sslmode=disable",
        server.port
    );
    connect(&url).await.unwrap();
    server.finish();
}

#[tokio::test]
async fn an_opening_that_is_dropped_closes_the_socket() {
    let server = serve(|mut peer| {
        peer.startup();
        peer.expect_end();
    });
    let url = server.url();
    let opening = connect(&url);
    let waited = tokio::time::timeout(Duration::from_millis(100), opening).await;
    assert!(waited.is_err());
    server.finish();
}

/// A cancel request goes to the address of the connection, on a connection
/// of its own, and is all that is sent there.
#[tokio::test]
async fn a_cancel_request_is_a_connection_of_its_own() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = serve_all(|listener| {
        let mut first = super::server::accept(listener);
        first.log_in();
        let mut second = super::server::accept(listener);
        let request = second.untyped();
        assert_eq!(
            request,
            [&[4, 210, 22, 46], &be(KEY.0)[..], &be(KEY.1)].concat()
        );
        drop(second);
        first.expect_end();
    });
    let connector = Connector::new(server.url().parse::<Settings>().unwrap()).unwrap();
    let conn = connector.connect(soon()).await.unwrap();
    let mut channel = connector.dial(conn.peer(), soon()).await.unwrap();
    let request = conn.backend_key().unwrap().cancel_request();
    channel.write_all(&request).await.unwrap();
    assert_eq!(channel.read(&mut [0; 8]).await.unwrap(), 0);
    drop(conn);
    server.finish();
}
