mod common;
use common::*;

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener as StdTcpListener;
use std::thread;

// ── TCP tests ─────────────────────────────────────────────────────────────────

#[test]
fn std_tcp_connects_sends_and_reads_reply() {
    let listener = StdTcpListener::bind(("127.0.0.1", 0)).expect("bind tcp listener");
    let port = listener.local_addr().expect("listener addr").port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("accept tcp client");
        let mut buf = [0u8; 64];
        let read = socket.read(&mut buf).expect("read tcp request");
        assert_eq!(
            std::str::from_utf8(&buf[..read]).expect("utf8 request"),
            "PING\n"
        );
        socket.write_all(b"PONG\n").expect("write tcp response");
    });

    let project = TestDir::new("stdlib-tcp");
    let main_path = project.abs("main.ryo");

    fs::write(
        &main_path,
        format!(
            r#"
            import {{ connect }} from "std/net/tcp"

            server {{
                get "/tcp" {{
                    let sock = connect("127.0.0.1", {port})
                    sock.send("PING\n")
                    let chunks = sock.incoming() |> take(1)
                    return json({{
                        count: chunks.len(),
                        reply: chunks[0].trim()
                    }})
                }}
            }}
        "#
        ),
    )
    .expect("write main");

    let body = response_json(
        exec_route_from_file(&main_path, "GET", "/tcp", None, false).expect("execute tcp route"),
    );
    server.join().expect("join tcp server");

    assert_eq!(body["count"], 1);
    assert_eq!(body["reply"], "PONG");
}
