//! A mebibyte in one document: of brackets, of a chain, of one line. The server
//! answers all that can be asked about it, checks it, and keeps going, on the
//! 2 MiB of stack that a thread has here.
//!
//! The parser stops at some depth of nesting, and until then it looks at every
//! open bracket for each token when it is built for debugging. So most of the
//! brackets here are nested as deep as a program may nest them and no deeper;
//! those that never close are many only in a release build.
//!
//! Whether an answer comes is the question here, and not when: a debug build
//! formats a mebibyte of brackets in more than ten seconds, and nobody knows
//! what else the machine has to do. How long things may take is asked in
//! `speed.rs`.

mod client;

use client::{Client, Files, PATIENCE};
use serde_json::{Value, json};

const MANIFEST: &str = "[package]\nname = \"harbour\"\nedition = \"1\"\nkind = \"lib\"\n";
const MIB: usize = 1 << 20;

/// A server, and an editor that can wait.
fn start() -> Client {
    let mut client = Client::with(ryo_lsp::serve);
    client.patience = PATIENCE * 6;
    client
}

/// Repeats a piece until there is a mebibyte of it.
fn filled(piece: &str) -> String {
    piece.repeat(MIB / piece.len() + 1)
}

/// Opens this text, and asks all there is to ask. Gives the names of the symbols
/// and the number of folds.
fn asked(text: &str) -> (Vec<String>, usize) {
    let files = Files::new(&[("ryo.toml", MANIFEST), ("b.ryo", "fn b() -> Boat {}\n")]);
    let mut client = start();
    client.initialize(json!({"capabilities": {}, "rootUri": files.uri("")}));
    let uri = files.uri("a.ryo");
    client.open(&uri, 1, text);
    let about = json!({"textDocument": {"uri": uri}});
    let symbols = client.ask("textDocument/documentSymbol", about.clone());
    let folds = client.ask("textDocument/foldingRange", about.clone());
    let layout = client.ask("textDocument/formatting", about);
    let symbols = client.answer(symbols).unwrap();
    let symbols = symbols.as_array().expect("a list");
    let names = symbols
        .iter()
        .map(|one| one["name"].as_str().unwrap().to_owned());
    let folds = client
        .answer(folds)
        .unwrap()
        .as_array()
        .expect("a list")
        .len();
    let layout = client.answer(layout).unwrap();
    assert!(layout.is_array() || layout.is_null());
    client.until("the diagnostics", |client| {
        (client.published.get(&uri)?.version == Some(1)).then_some(())
    });
    // The other file was checked with it.
    let b = client.problems().remove(&files.uri("b.ryo"));
    assert_eq!(b.unwrap(), ["NAM0006 0:10-0:14"]);
    let shown = |one: &client::Received| one.message["method"] == "window/showMessage";
    assert!(!client.all.iter().any(shown), "{}", client.transcript());
    client.change(&uri, 2, "");
    client.until("the next text", |client| {
        (client.published[&uri].version == Some(2)).then_some(())
    });
    assert_eq!(client.get("$/x", Value::Null), Err(-32601));
    client.shut_down();
    (names.collect(), folds)
}

#[test]
fn a_mebibyte_of_brackets() {
    let deep = 250;
    let nest = format!("{}1{}\n", "(\n".repeat(deep), ")".repeat(deep));
    let text = format!("fn a() {{\n{}}}\nfn last() {{}}\n", filled(&nest));
    let (names, folds) = asked(&text);
    assert_eq!(names, ["a", "last"]);
    // One for the body, and one for each line that opens a bracket which closes
    // two lines or more below it.
    let nests = MIB / nest.len() + 1;
    assert!(folds >= nests * (deep - 2), "{folds} {nests}");
}

#[test]
fn many_brackets_that_never_close() {
    let many = if cfg!(debug_assertions) { 4 << 10 } else { MIB };
    for bracket in ["(", "[", "{", ")", "}", "<a>", "${"] {
        asked(&format!(
            "fn a() {{ {}",
            bracket.repeat(many / bracket.len())
        ));
    }
}

#[test]
fn a_mebibyte_of_a_chain() {
    let text = format!("fn a(a: int) {{ a{} }}\nfn last() {{}}\n", filled(".b"));
    assert_eq!(asked(&text).0, ["a", "last"]);
}

#[test]
fn a_mebibyte_of_one_line() {
    let text = format!("let a = [{}1]; fn last() {{}}\n", filled("1, "));
    assert_eq!(asked(&text), (vec!["a".to_owned(), "last".to_owned()], 0));
}

/// A path of as many bytes as one can have, of as many names as that holds,
/// that shares none of its directories with that of another number.
fn far(number: usize) -> String {
    let path = format!("/{number:05}{}", "/a".repeat(2047));
    path[..4095 - "/a.ryo".len()].to_owned() + "/a.ryo"
}

#[test]
fn a_mebibyte_of_a_uri() {
    let files = Files::new(&[("ryo.toml", MANIFEST), ("b.ryo", "fn b() -> Boat {}\n")]);
    let far = format!("file://{}", filled("/a"));
    let folders = json!([{"uri": far, "name": "a"}, {"uri": files.uri(""), "name": "b"}]);
    // This has the usual patience: nothing here is work for anybody. Nor does the
    // client take symbols with children, so each would be sent with the URI.
    let mut client = Client::with(ryo_lsp::serve);
    client.initialize(json!({"capabilities": {}, "workspaceFolders": folders}));
    let text = "fn a() -> Boat {}\n".repeat(10_000);
    for uri in [
        format!("{far}/a.ryo"),
        format!("{}?{far}", files.uri("a.ryo")),
    ] {
        client.open(&uri, 1, &text);
        client.change(&uri, 2, &text);
        client.watched(&[&uri]);
        let about = json!({"textDocument": {"uri": uri}});
        let symbols = client.get("textDocument/documentSymbol", about);
        assert_eq!(symbols, Ok(Value::Null));
        client.close(&uri);
    }
    let refused = client.all.iter().filter(|one| {
        let message = one.message["params"]["message"].as_str();
        message.is_some_and(|text| text.contains("a URI has at most"))
    });
    assert_eq!(refused.count(), 2);
    let b = files.uri("b.ryo");
    client.open(&b, 1, "fn b() -> Boat {}\n");
    client.until("the diagnostics", |client| {
        (client.published.get(&b)?.version == Some(1)).then_some(())
    });
    assert_eq!(client.problems()[&b], ["NAM0006 0:10-0:14"]);
    assert!(client.published.keys().all(|one| *one == b));
    client.shut_down();
}

#[test]
fn a_mebibyte_of_paths() {
    // Each file is in two thousand directories, and in none that is there. All
    // of them are looked for at every message.
    let mut client = start();
    client.initialize(json!({"capabilities": {}}));
    let uris: Vec<String> = (0..256).map(|one| format!("file://{}", far(one))).collect();
    for uri in &uris {
        client.open(uri, 1, "");
    }
    client.until("the last", |client| {
        let versions = uris.iter().map(|uri| client.published.get(uri)?.version);
        versions.collect::<Option<Vec<i64>>>()
    });
    client.shut_down();
}
