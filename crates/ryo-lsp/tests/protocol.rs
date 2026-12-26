//! The protocol: which message gets which answer, in which order, and how the
//! server ends. Each test drives a server through its streams.

mod client;

use client::{Client, Files, Received, framed, is_answer};
use ryo_driver::command::{Console, Exit};
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

fn start() -> Client {
    Client::with(ryo_lsp::serve)
}

/// A client without any capability and without a workspace.
fn nobody() -> Value {
    json!({"capabilities": {}})
}

fn about(uri: &str) -> Value {
    json!({"textDocument": {"uri": uri}})
}

/// Sends a body as it is, whatever is in it.
fn body(client: &mut Client, body: &[u8]) {
    client.bytes(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
    client.bytes(body);
}

/// The answers that came, each as its id and the code of its error, which is 0
/// if it has a result.
fn answers(client: &Client) -> Vec<(Value, i64)> {
    let all = client.all.iter().map(|one| &one.message);
    let answers = all.filter(|message| is_answer(message)).map(|message| {
        let code = message["error"]["code"].as_i64();
        (message["id"].clone(), code.unwrap_or(0))
    });
    answers.collect()
}

/// Asks for something that the server does not know, and waits for that: all
/// that was sent before has been dealt with then.
fn settle(client: &mut Client) {
    assert_eq!(client.get("$/settle", Value::Null), Err(-32601));
}

#[test]
fn a_body_that_is_no_message_is_answered() {
    let mut client = start();
    client.initialize(nobody());
    let bodies: [(&[u8], Value, i64); 16] = [
        (b"", Value::Null, -32700),
        (b"{", Value::Null, -32700),
        (b"{\"id\":1,\"method\":\"x\"} 2", Value::Null, -32700),
        (b"{\"id\":1,\"method\":\"\xff\"}", Value::Null, -32700),
        (b"null", Value::Null, -32600),
        (b"[{\"id\":1,\"method\":\"shutdown\"}]", Value::Null, -32600),
        (b"{}", Value::Null, -32600),
        (b"{\"id\":1}", json!(1), -32600),
        (b"{\"id\":\"one\",\"params\":{}}", json!("one"), -32600),
        (b"{\"id\":null}", Value::Null, -32600),
        (
            b"{\"id\":null,\"method\":\"shutdown\"}",
            Value::Null,
            -32600,
        ),
        (b"{\"id\":1.5,\"method\":\"shutdown\"}", Value::Null, -32600),
        (b"{\"id\":[1],\"method\":\"exit\"}", Value::Null, -32600),
        (b"{\"id\":true,\"result\":1}", Value::Null, -32600),
        (b"{\"method\":7}", Value::Null, -32600),
        (b"{\"id\":2,\"method\":7}", json!(2), -32600),
    ];
    for (bytes, ..) in &bodies {
        body(&mut client, bytes);
    }
    settle(&mut client);
    let found = answers(&client);
    let expected: Vec<(Value, i64)> = bodies.map(|(_, id, code)| (id, code)).into();
    // The first is that of `initialize`, the last that of `settle`.
    assert_eq!(found[1..found.len() - 1], expected);
    client.shut_down();
}

#[test]
fn a_body_that_is_too_long_is_answered_and_the_next_one_read() {
    let mut client = start();
    // The longest that is read, and is no JSON, and one that is longer.
    let longest = 32 * 1024 * 1024;
    for long in [longest, longest + 1] {
        client.bytes(format!("Content-Length: {long}\r\n\r\n").as_bytes());
        let piece = vec![b'['; 1 << 20];
        for _ in 0..32 {
            client.bytes(&piece);
        }
        client.bytes(&piece[..long - longest]);
    }
    client.initialize(nobody());
    let answers = answers(&client);
    let refused = [(Value::Null, -32700), (Value::Null, -32600)];
    assert_eq!(answers[..2], refused);
    assert_eq!((answers.len(), answers[2].1), (3, 0));
    client.shut_down();
}

#[test]
fn a_response_is_not_answered() {
    let mut client = start();
    client.initialize(nobody());
    client.send(&json!({"id": 5, "result": null}));
    client.send(&json!({"id": 6, "error": {"code": 1, "message": "no"}}));
    client.send(&json!({"id": "x", "result": {"method": 1}}));
    client.send(&json!({"result": 1}));
    settle(&mut client);
    assert_eq!(answers(&client).len(), 2);
    client.shut_down();
}

#[test]
fn before_initialize_nothing_else_is_done() {
    let files = Files::new(&[("a.ryo", "fn a() -> Boat {}\n")]);
    let mut client = start();
    let uri = files.uri("a.ryo");
    for method in ["shutdown", "textDocument/documentSymbol", "$/x", "nonsense"] {
        assert_eq!(client.get(method, about(&uri)), Err(-32002), "{method}");
    }
    // Dropped, whether they fit or not.
    client.open(&uri, 1, "fn a() {}\n");
    client.notify("textDocument/didOpen", json!({}));
    client.notify("initialized", json!({}));
    // A wrong `initialize` is none.
    assert_eq!(client.get("initialize", json!({})), Err(-32602));
    assert_eq!(client.get("initialize", Value::Null), Err(-32602));
    assert_eq!(client.get("shutdown", Value::Null), Err(-32002));
    client.initialize(nobody());
    let symbols = client.get("textDocument/documentSymbol", about(&uri));
    assert_eq!(symbols, Ok(Value::Null), "it was never opened");
    assert_eq!(client.count("window/logMessage"), 0);
    client.shut_down();
}

#[test]
fn from_the_answer_to_initialize_on_everything_is_served() {
    let mut client = start();
    client.get("initialize", nobody()).unwrap();
    // `initialized` has not come, and may never.
    client.open("file:///w/a.ryo", 1, "fn a() {}\n");
    let symbols = client.get("textDocument/documentSymbol", about("file:///w/a.ryo"));
    assert_eq!(symbols.unwrap()[0]["name"], "a");
    client.until("the diagnostics", |client| {
        client.published.get("file:///w/a.ryo").cloned()
    });
    client.shut_down();
}

#[test]
fn initialize_comes_once() {
    let mut client = start();
    client.initialize(nobody());
    assert_eq!(client.get("initialize", nobody()), Err(-32600));
    assert_eq!(client.get("initialize", json!(1)), Err(-32600));
    client.shut_down();
}

#[test]
fn after_shutdown_only_exit_counts() {
    let mut client = start();
    client.initialize(nobody());
    assert_eq!(client.get("shutdown", Value::Null), Ok(Value::Null));
    let before = client.all.len();
    client.open("file:///w/a.ryo", 1, "fn a() -> Boat {}\n");
    client.notify("textDocument/didOpen", json!({}));
    for method in ["initialize", "shutdown", "textDocument/formatting", "x"] {
        assert_eq!(client.get(method, nobody()), Err(-32600), "{method}");
    }
    assert_eq!(client.all.len(), before + 4, "{}", client.transcript());
    client.notify("exit", Value::Null);
    assert_eq!(client.end().exit.unwrap(), Exit::Good);
}

#[test]
fn what_nobody_knows_is_an_error_if_it_is_a_request() {
    let mut client = start();
    client.initialize(nobody());
    for method in [
        "$/x",
        "",
        "textDocument/hover",
        "textDocument/definition",
        "textDocument/completion",
        "textDocument/codeAction",
        // These are no requests.
        "initialized",
        "exit",
        "textDocument/didOpen",
        "$/cancelRequest",
    ] {
        assert_eq!(client.get(method, json!({})), Err(-32601), "{method}");
    }
    let before = client.all.len();
    // And these are no notifications.
    for method in [
        "$/x",
        "x",
        "shutdown",
        "initialize",
        "textDocument/formatting",
    ] {
        client.notify(method, json!([1]));
    }
    settle(&mut client);
    assert_eq!(client.all.len(), before + 1, "{}", client.transcript());
    client.shut_down();
}

#[test]
fn params_that_do_not_fit_are_an_error_or_a_warning() {
    let mut client = start();
    client.initialize(nobody());
    for method in ["documentSymbol", "foldingRange", "formatting"] {
        for params in [
            json!(null),
            json!([]),
            json!({}),
            json!({"textDocument": {"uri": 1}}),
        ] {
            let method = format!("textDocument/{method}");
            assert_eq!(client.get(&method, params), Err(-32602), "{method}");
        }
    }
    let document =
        |version: Value| json!({"uri": "file:///w/a.ryo", "version": version, "text": ""});
    let range = json!({"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}});
    let edit = json!([{"range": range, "text": ""}]);
    let notifications = [
        (
            "textDocument/didOpen",
            json!({"textDocument": document(json!("1"))}),
        ),
        (
            "textDocument/didChange",
            json!({"textDocument": document(json!(1)), "contentChanges": edit}),
        ),
        ("textDocument/didSave", json!({})),
        ("textDocument/didClose", json!({"textDocument": []})),
        ("workspace/didChangeWatchedFiles", json!({"changes": {}})),
        ("$/cancelRequest", json!({"id": null})),
    ];
    for (count, (method, params)) in notifications.into_iter().enumerate() {
        client.notify(method, params);
        settle(&mut client);
        assert_eq!(client.count("window/logMessage"), count + 1, "{method}");
        let message = &client.all[client.all.len() - 2].message;
        assert_eq!(message["params"]["type"], 2, "{method}");
        let text = message["params"]["message"].as_str().unwrap();
        assert!(text.contains(method), "{text}");
    }
    client.shut_down();
}

#[test]
fn the_server_ends_as_the_editor_left() {
    // Without a word, before and after `initialize`.
    let ended = start().end();
    assert_eq!((ended.exit.unwrap(), &*ended.err), (Exit::Refused, ""));
    let mut client = start();
    client.notify("exit", Value::Null);
    assert_eq!(client.end().exit.unwrap(), Exit::Refused);
    let mut client = start();
    client.initialize(nobody());
    assert_eq!(client.end().exit.unwrap(), Exit::Refused);
    let mut client = start();
    client.initialize(nobody());
    client.notify("exit", Value::Null);
    assert_eq!(client.end().exit.unwrap(), Exit::Refused);
    // The input ends after `shutdown`, which is as good as an `exit`.
    let mut client = start();
    client.initialize(nobody());
    client.get("shutdown", Value::Null).unwrap();
    assert_eq!(client.end().exit.unwrap(), Exit::Good);
}

#[test]
fn a_broken_header_ends_the_server_with_a_sentence() {
    let long = format!("X: {}\r\n\r\n", "x".repeat(9000));
    for (bytes, why) in [
        ("hello\r\n\r\n", "colon"),
        ("\r\n", "has no `Content-Length`"),
        ("Content-Type: x\r\n\r\n{}", "has no `Content-Length`"),
        ("Content-Length: 2\r\ncontent-length: 2\r\n\r\n{}", "two"),
        ("Content-Length: -2\r\n\r\n{}", "no number"),
        (&long, "too long"),
        ("Content-Length: 2\r\n", "ends in the header"),
        ("Content-Length: 2\r\n\r\n{", "ends in a message"),
    ] {
        // Also after `shutdown`: this is no way to leave.
        for shut in [false, true] {
            let mut client = start();
            client.initialize(nobody());
            if shut {
                client.get("shutdown", Value::Null).unwrap();
            }
            client.bytes(bytes.as_bytes());
            let ended = client.end();
            assert_eq!(ended.exit.unwrap(), Exit::Failed, "{bytes:?}");
            assert!(ended.err.contains(why), "{bytes:?}: {}", ended.err);
            assert_eq!(ended.err.matches('\n').count(), 1, "{}", ended.err);
        }
    }
}

#[test]
fn initialize_says_what_the_server_can_do() {
    let encodings = |list: Value| json!({"capabilities": {"general": {"positionEncodings": list}}});
    for (params, encoding) in [
        (nobody(), "utf-16"),
        (encodings(json!(null)), "utf-16"),
        (encodings(json!([])), "utf-16"),
        (encodings(json!(["utf-32"])), "utf-16"),
        (encodings(json!(["utf-16", "utf-8"])), "utf-8"),
        (encodings(json!(["utf-8"])), "utf-8"),
    ] {
        let mut client = start();
        let expected = json!({
            "capabilities": {
                "positionEncoding": encoding,
                "textDocumentSync": {"openClose": true, "change": 1, "save": true},
                "documentSymbolProvider": true,
                "foldingRangeProvider": true,
                "documentFormattingProvider": true,
            },
            "serverInfo": {"name": "ryo", "version": env!("CARGO_PKG_VERSION")},
        });
        assert_eq!(client.initialize(params), expected);
        client.shut_down();
    }
}

#[test]
fn a_client_that_can_watch_files_is_asked_to_once() {
    let can = |can: bool| {
        let watched = json!({"dynamicRegistration": can});
        json!({"capabilities": {"workspace": {"didChangeWatchedFiles": watched}}})
    };
    let mut client = start();
    client.get("initialize", can(true)).unwrap();
    settle(&mut client);
    assert_eq!(client.count("client/registerCapability"), 0);
    client.notify("initialized", json!({}));
    client.notify("initialized", json!({}));
    settle(&mut client);
    assert_eq!(client.count("client/registerCapability"), 1);
    let is_it = |one: &&Received| one.message["method"] == "client/registerCapability";
    let asked = client.all.iter().find(is_it).unwrap();
    let all = asked.message["params"]["registrations"].as_array().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0]["method"], "workspace/didChangeWatchedFiles");
    let watched = ["**/ryo.toml", "**/ryo.lock", "**/.ryo/deps/*", "**/*.ryo"];
    let watchers = json!(watched.map(|one| json!({"globPattern": one})));
    assert_eq!(all[0]["registerOptions"]["watchers"], watchers);
    client.shut_down();
    let mut client = start();
    client.initialize(can(false));
    settle(&mut client);
    assert_eq!(client.count("client/registerCapability"), 0);
    client.shut_down();
}

#[test]
fn requests_are_answered_in_their_order_each_once() {
    let mut client = start();
    client.initialize(nobody());
    let uri = "file:///w/a.ryo";
    let mut expected = Vec::new();
    for round in 0..40_i64 {
        client.open(uri, round, &format!("fn a{round}() {{\n}}\n"));
        let methods = [
            "textDocument/documentSymbol",
            "x",
            "textDocument/foldingRange",
        ];
        for method in methods {
            expected.push(client.ask(method, about(uri)));
        }
    }
    let last = *expected.last().unwrap();
    client.answer(last).unwrap();
    let found = answers(&client).into_iter().skip(1);
    let found: Vec<i64> = found.map(|(id, _)| id.as_i64().unwrap()).collect();
    assert_eq!(found, expected);
    // And each is about the text that was there when it was asked.
    for (round, id) in expected.iter().step_by(3).enumerate() {
        let symbols = client.answer(*id).unwrap();
        assert_eq!(symbols[0]["name"], format!("a{round}"));
    }
    client.shut_down();
}

#[test]
fn a_request_about_what_is_not_open_gets_null() {
    let files = Files::new(&[("a.ryo", "fn a() {\n}\n")]);
    let mut client = start();
    client.initialize(nobody());
    let methods = ["documentSymbol", "foldingRange", "formatting"];
    let methods = methods.map(|method| format!("textDocument/{method}"));
    let uri = files.uri("a.ryo");
    for method in &methods {
        assert_eq!(client.get(method, about(&uri)), Ok(Value::Null));
    }
    client.open(&uri, 1, "fn a() {\n}\n");
    for method in &methods {
        assert!(client.get(method, about(&uri)).unwrap().is_array());
    }
    client.close(&uri);
    for method in &methods {
        assert_eq!(client.get(method, about(&uri)), Ok(Value::Null));
    }
    // Only a source has symbols, folds and a layout.
    let uri = files.uri("ryo.toml");
    client.open(&uri, 1, "fn a() {\n}\n");
    for method in &methods {
        assert_eq!(client.get(method, about(&uri)), Ok(Value::Null));
    }
    client.shut_down();
}

#[test]
fn a_document_without_a_path_has_all_but_diagnostics() {
    let mut client = start();
    client.initialize(nobody());
    let text = "fn  a() -> Boat {\n  1\n}\n";
    for uri in [
        "untitled:Untitled-1",
        "file://host/w/a.ryo",
        "file:///w/%00.ryo",
        "x",
    ] {
        client.open(uri, 1, text);
        let symbols = client.get("textDocument/documentSymbol", about(uri));
        assert_eq!(symbols.unwrap()[0]["name"], "a", "{uri}");
        let folds = client.get("textDocument/foldingRange", about(uri));
        assert_eq!(folds, Ok(json!([{"startLine": 0, "endLine": 1}])), "{uri}");
        let edits = client.get("textDocument/formatting", about(uri)).unwrap();
        assert_eq!(edits[0]["newText"], "fn a() -> Boat {\n", "{uri}");
    }
    // One with a path is published after them, and they are not.
    client.open("file:///w/a.ryo", 1, text);
    client.until("the diagnostics", |client| {
        client.published.get("file:///w/a.ryo").cloned()
    });
    let mut others = client
        .published
        .keys()
        .filter(|uri| !uri.starts_with("file:///w/"));
    assert_eq!(others.next(), None);
    client.shut_down();
}

#[test]
fn symbols_have_the_form_that_the_client_knows() {
    let text = "type Ship {\n  name: str\n}\n";
    let uri = "file:///w/a.ryo";
    let mut client = start();
    client.initialize(nobody());
    client.open(uri, 1, text);
    let flat = client
        .get("textDocument/documentSymbol", about(uri))
        .unwrap();
    let range = |a: [u32; 4]| json!({"start": {"line": a[0], "character": a[1]}, "end": {"line": a[2], "character": a[3]}});
    let expected = json!([
        {"name": "Ship", "kind": 23, "location": {"uri": uri, "range": range([0, 0, 2, 1])}},
        {"name": "name", "kind": 8, "location": {"uri": uri, "range": range([1, 2, 1, 11])}, "containerName": "Ship"},
    ]);
    assert_eq!(flat, expected);
    client.shut_down();
    let mut client = start();
    let symbols = json!({"hierarchicalDocumentSymbolSupport": true});
    client.initialize(json!({"capabilities": {"textDocument": {"documentSymbol": symbols}}}));
    client.open(uri, 1, text);
    let nested = client
        .get("textDocument/documentSymbol", about(uri))
        .unwrap();
    let field = json!({"name": "name", "kind": 8, "range": range([1, 2, 1, 11]), "selectionRange": range([1, 2, 1, 6])});
    let expected = json!([{
        "name": "Ship", "kind": 23, "range": range([0, 0, 2, 1]), "selectionRange": range([0, 5, 0, 9]),
        "children": [field],
    }]);
    assert_eq!(nested, expected);
    client.shut_down();
}

#[test]
fn a_program_with_errors_keeps_its_symbols_and_folds_but_has_no_layout() {
    let mut client = start();
    client.initialize(nobody());
    let uri = "untitled:a";
    client.open(uri, 1, "fn a() {\n  %\n}\nlet b = 1 1\nfn c() {\n\n}\n");
    let symbols = client
        .get("textDocument/documentSymbol", about(uri))
        .unwrap();
    let names: Vec<&str> = symbols
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|one| one["name"].as_str())
        .collect();
    assert_eq!(names, ["a", "b", "c"]);
    let folds = client.get("textDocument/foldingRange", about(uri)).unwrap();
    let expected = json!([{"startLine": 0, "endLine": 1}, {"startLine": 4, "endLine": 5}]);
    assert_eq!(folds, expected);
    let layout = client.get("textDocument/formatting", about(uri));
    assert_eq!(layout, Ok(Value::Null));
    client.shut_down();
}

/// An input that says when the server asks for its last piece, and an output
/// whose first write waits for that. So what stands in the input is all there
/// before the server has answered `initialize`.
struct Pieces(std::vec::IntoIter<Vec<u8>>, Sender<()>, usize);

impl Read for Pieces {
    fn read(&mut self, room: &mut [u8]) -> io::Result<usize> {
        if self.0.len() == self.2 {
            let _ = self.1.send(());
        }
        let Some(piece) = self.0.next() else {
            return Ok(0);
        };
        room[..piece.len()].copy_from_slice(&piece);
        Ok(piece.len())
    }
}

struct Waits(Option<Receiver<()>>, Arc<Mutex<Vec<u8>>>);

impl Write for Waits {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if let Some(there) = self.0.take() {
            there.recv().unwrap();
        }
        self.1.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// What the server answers to these messages, of which all but the last `rest`
/// are there before it does anything but `initialize`.
fn at_once(messages: &[Value], rest: usize) -> Vec<(Value, i64)> {
    let (sender, receiver) = channel();
    let pieces: Vec<Vec<u8>> = messages.iter().map(framed).collect();
    let input = Pieces(pieces.into_iter(), sender, rest);
    let written = Arc::new(Mutex::new(Vec::new()));
    let mut out = Waits(Some(receiver), Arc::clone(&written));
    let mut err = Vec::new();
    let mut console = Console {
        out: &mut out,
        err: &mut err,
        color: false,
    };
    ryo_lsp::serve(input, &mut console).unwrap();
    let written = String::from_utf8(written.lock().unwrap().clone()).unwrap();
    let bodies = written.split("Content-Length: ").skip(1);
    let bodies = bodies.map(|frame| frame.split_once("\r\n\r\n").unwrap().1);
    let messages = bodies.map(|body| serde_json::from_str::<Value>(body).unwrap());
    let answers = messages.map(|message| {
        let code = message["error"]["code"].as_i64();
        (message["id"].clone(), code.unwrap_or(0))
    });
    answers.collect()
}

fn request(id: Value, method: &str) -> Value {
    json!({"id": id, "method": method, "params": {"capabilities": {}, "textDocument": {"uri": "x"}}})
}

fn cancel(id: Value) -> Value {
    json!({"method": "$/cancelRequest", "params": {"id": id}})
}

#[test]
fn a_request_whose_cancel_is_there_already_is_not_done() {
    let symbols = |id: Value| request(id, "textDocument/documentSymbol");
    let found = at_once(
        &[
            request(json!(1), "initialize"),
            symbols(json!(2)),
            symbols(json!(3)),
            symbols(json!("4")),
            cancel(json!(3)),
            // No request has these ids, or it was answered before.
            cancel(json!(4)),
            cancel(json!("3")),
            cancel(json!(1)),
            symbols(json!(5)),
            cancel(json!("4")),
            cancel(json!(6)),
            symbols(json!(7)),
        ],
        0,
    );
    let expected = [
        (json!(1), 0),
        (json!(2), 0),
        (json!(3), -32800),
        (json!("4"), -32800),
        (json!(5), 0),
        (json!(7), 0),
    ];
    assert_eq!(found, expected);
}

#[test]
fn sixteen_messages_are_looked_at_and_no_more() {
    // The request, and its cancel this many messages behind it.
    let behind = |distance: usize| {
        let mut messages = vec![request(json!(1), "initialize"), request(json!(2), "x")];
        messages.extend((1..distance).map(|_| json!({"method": "nothing"})));
        messages.push(cancel(json!(2)));
        messages.push(json!({"method": "exit"}));
        messages
    };
    // The channel holds the request and 15 more.
    for distance in [1, 2, 14, 15] {
        let found = at_once(&behind(distance), 1);
        assert_eq!(found[1], (json!(2), -32800), "{distance}");
    }
    for distance in [17, 18, 40] {
        let messages = behind(distance);
        let found = at_once(&messages, messages.len() - 17);
        assert_eq!(found[1], (json!(2), -32601), "{distance}");
    }
}

#[test]
fn a_cancel_does_nothing_before_initialize() {
    let found = at_once(
        &[
            request(json!(2), "x"),
            cancel(json!(2)),
            request(json!(3), "initialize"),
            cancel(json!(3)),
        ],
        0,
    );
    assert_eq!(found, [(json!(2), -32002), (json!(3), 0)]);
}

#[test]
fn an_output_that_fails_ends_the_server_with_the_error() {
    struct Fails;
    impl Write for Fails {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("the cable is out"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    // The input does not end: the server does not wait for it.
    let (input, mut writer) = io::pipe().unwrap();
    writer
        .write_all(&framed(&request(json!(1), "initialize")))
        .unwrap();
    let mut err = Vec::new();
    let mut console = Console {
        out: &mut Fails,
        err: &mut err,
        color: false,
    };
    let error = ryo_lsp::serve(input, &mut console).unwrap_err();
    assert_eq!(error.to_string(), "the cable is out");
    drop(writer);
}

#[test]
fn every_message_is_flushed_on_its_own() {
    #[derive(Default)]
    struct Counts(Vec<u8>, usize, bool);
    impl Write for Counts {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.extend_from_slice(bytes);
            self.2 = true;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            self.1 += usize::from(self.2);
            self.2 = false;
            Ok(())
        }
    }
    let messages = [
        request(json!(1), "initialize"),
        request(json!(2), "x"),
        request(json!(3), "y"),
    ];
    let input: Vec<u8> = messages.iter().flat_map(framed).collect();
    let (mut out, mut err) = (Counts::default(), Vec::new());
    let mut console = Console {
        out: &mut out,
        err: &mut err,
        color: false,
    };
    ryo_lsp::serve(io::Cursor::new(input), &mut console).unwrap();
    assert_eq!((out.1, out.2), (3, false));
}
