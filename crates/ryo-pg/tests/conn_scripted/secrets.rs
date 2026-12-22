//! No error shows the password, the URL or anything computed from the
//! password: every way an opening can fail, with a password that can be
//! recognised in each of its forms.

use std::error::Error;
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use ryo_pg::conn::{ConnectError, Connector, Settings};

use super::server::{
    Peer, be, error, greeting, message, parameter, ready, request, serve, serve_socket,
};
use super::soon;

/// The password in the URL, and what it is.
const ENCODED: &str = "Zx%21%2Fq%40Secr%C3%A9t";
const PASSWORD: &str = "Zx!/q@Secrét";

/// All that the error says, in every form it has, and those of its sources.
fn everything(error: ConnectError) -> String {
    let mut said = format!("{error} {error:?} {error:#?}");
    let mut source = error.source();
    while let Some(error) = source {
        said += &format!(" {error} {error:?}");
        source = error.source();
    }
    let error = error.into_db_error();
    said + &format!(" {error} {error:?}")
}

/// Fails if `said` has the password or a part of it, in the clear, encoded,
/// or in what the client sent because of it.
fn assert_nothing_in(said: &str, sent: &[Vec<u8>], what: &str) {
    let mut secrets = vec![
        ENCODED.to_owned(),
        PASSWORD.to_owned(),
        // Pieces that no name of a temporary directory can have.
        "Zx!".to_owned(),
        "@Secr".to_owned(),
        BASE64.encode(PASSWORD),
        "postgresql://".to_owned(),
        // The bytes, as the `Debug` form of a list shows them.
        format!("{:?}", PASSWORD.as_bytes())[1..20].to_owned(),
    ];
    for sent in sent {
        let sent = String::from_utf8_lossy(sent);
        if let Some((_, proof)) = sent.split_once(",p=") {
            secrets.push(proof.to_owned());
        }
        secrets.push(sent.trim_end_matches('\0').to_owned());
    }
    for secret in secrets {
        assert!(!said.contains(&secret), "{what}: `{secret}` in: {said}");
    }
}

/// What a server says at one point; `NONCE` stands for the client's.
type Script = Vec<Vec<u8>>;

fn scripts() -> Vec<(&'static str, Script)> {
    let sasl = || request(10, b"SCRAM-SHA-256\0\0");
    let challenge = |text: &str| request(11, text.as_bytes());
    let good = || challenge("r=NONCEx,s=c2FsdA==,i=4096");
    let last = |text: &str| request(12, text.as_bytes());
    let refusal = || error(b'E', "FATAL", "28P01", "password authentication failed");
    let mut wrong_zone = request(0, &[]);
    wrong_zone.extend(parameter("client_encoding", "UTF8"));
    wrong_zone.extend(parameter("server_encoding", "UTF8"));
    wrong_zone.extend(parameter("TimeZone", "CET"));
    wrong_zone.extend(ready(b'I'));
    vec![
        ("the end", vec![]),
        ("a refusal", vec![refusal()]),
        ("cleartext", vec![request(3, &[]), refusal()]),
        ("MD5", vec![request(5, b"salt"), refusal()]),
        ("the end after cleartext", vec![request(3, &[])]),
        (
            "another request after cleartext",
            vec![request(3, &[]), request(3, &[])],
        ),
        ("an unknown method", vec![request(99, b"what")]),
        ("GSSAPI", vec![request(7, &[])]),
        ("another mechanism", vec![request(10, b"OAUTHBEARER\0\0")]),
        ("the end after the first message", vec![sasl()]),
        ("a refusal of the first message", vec![sasl(), refusal()]),
        (
            "another nonce",
            vec![sasl(), challenge("r=other,s=c2FsdA==,i=4096")],
        ),
        (
            "no salt",
            vec![sasl(), challenge("r=NONCEx,s=,i=4096"), refusal()],
        ),
        ("no challenge", vec![sasl(), challenge("what")]),
        (
            "no iterations",
            vec![sasl(), challenge("r=NONCEx,s=c2FsdA==,i=0")],
        ),
        (
            "many iterations",
            vec![sasl(), challenge("r=NONCEx,s=c2FsdA==,i=100001")],
        ),
        (
            "a challenge that is not text",
            vec![sasl(), request(11, b"\xFF\xFE")],
        ),
        ("the end after the proof", vec![sasl(), good()]),
        ("a refusal of the proof", vec![sasl(), good(), refusal()]),
        ("a wrong signature", vec![sasl(), good(), last("v=AAAA")]),
        (
            "a signature that is none",
            vec![sasl(), good(), last("v=!")],
        ),
        (
            "an error for the proof",
            vec![sasl(), good(), last("e=invalid-proof")],
        ),
        (
            "a login without a signature",
            vec![sasl(), good(), greeting()],
        ),
        ("a message of no known type", vec![vec![b'?', 0, 0, 0, 4]]),
        (
            "a length that cannot be",
            vec![[&b"R"[..], &be(-1)].concat()],
        ),
        ("a row", vec![message(b'D', &[0, 0])]),
        ("the wrong time zone", vec![wrong_zone]),
    ]
}

/// Plays `script`: each part is an answer to one message of the client.
fn play<S: std::io::Read + std::io::Write>(
    mut peer: Peer<S>,
    script: Script,
    sent: &Mutex<Vec<Vec<u8>>>,
) {
    peer.startup();
    let mut nonce = String::new();
    for (index, part) in script.iter().enumerate() {
        let text = String::from_utf8_lossy(part);
        if part.starts_with(b"R") && text.contains("NONCE") {
            let body = text.split_once("r=").unwrap().1.replace("NONCE", &nonce);
            peer.send(&request(11, format!("r={body}").as_bytes()));
        } else {
            peer.send(part);
        }
        if index + 1 == script.len() && !part.starts_with(b"R") {
            break;
        }
        // The client answers, or it has given up.
        let Some((_, body)) = peer.message() else {
            return;
        };
        if let Some((_, own)) = String::from_utf8_lossy(&body).split_once(",r=") {
            nonce = own.split(',').next().unwrap().to_owned();
        }
        sent.lock().unwrap().push(body);
    }
}

#[tokio::test]
async fn no_failure_of_a_login_shows_a_secret() {
    for (what, script) in scripts() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let own = Arc::clone(&sent);
        let own_script = script.clone();
        let server = serve(move |peer| play(peer, own_script, &own));
        let port = server.port;
        let url = format!("postgresql://ada:{ENCODED}@127.0.0.1:{port}/app?sslmode=disable");
        check(&url, &sent, what).await;
        server.finish();

        // Where a password that can be read is sent as well.
        #[cfg(unix)]
        {
            sent.lock().unwrap().clear();
            let directory = tempfile::tempdir().unwrap();
            let own = Arc::clone(&sent);
            let server = serve_socket(directory.path(), move |peer| play(peer, script, &own));
            let path = directory.path().display();
            let url = format!("postgresql://ada:{ENCODED}@/app?host={path}");
            check(&url, &sent, what).await;
            server.finish();
        }
    }
}

async fn check(url: &str, sent: &Mutex<Vec<Vec<u8>>>, what: &str) {
    let settings: Settings = url.parse().unwrap();
    let shown = format!("{settings:?} {settings:#?}");
    let connector = Connector::new(settings).unwrap();
    let shown = format!("{shown} {connector:?} {connector:#?}");
    assert_nothing_in(&shown, &[], what);
    let refused = connector.connect(soon()).await.expect_err(what);
    let sent = sent.lock().unwrap();
    assert_nothing_in(&everything(refused), &sent, what);
}
