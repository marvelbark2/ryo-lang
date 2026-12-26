//! The loop and the thread that checks, with a check that the test holds in its
//! hand: it can take as long as it likes, find what it likes, or panic.

#[path = "../../tests/client/mod.rs"]
mod client;

use self::client::{Client, Files, PATIENCE};
use super::documents::Documents;
use super::message::Client as Editor;
use super::{Phase, Server, serve};
use crate::diagnostics::Diagnostics;
use crate::diagnostics::check::Check;
use ryo_base::{Diagnostic, Encoding, Span, codes};
use ryo_driver::check::{CheckError, Checked, FileLayer};
use ryo_driver::command::{Console, Exit};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

const MANIFEST: &str = "[package]\nname = \"harbour\"\nedition = \"1\"\nkind = \"lib\"\n";

fn with_check(check: Check) -> Client {
    let mut client = Client::with(|input, console| serve(input, console, check));
    client.initialize(json!({"capabilities": {}}));
    client
}

/// A check that says when it begins, with the text of `a.ryo`, and then waits
/// until it is told what to do.
struct Held {
    begun: Receiver<String>,
    go_on: Sender<()>,
}

fn held() -> (Held, Client) {
    let (begin, begun) = channel();
    let (go_on, wait) = channel();
    let check = move |package: &dyn FileLayer| {
        let text = package.read("a.ryo").unwrap_or_default();
        let _ = begin.send(String::from_utf8(text).unwrap());
        let _ = wait.recv();
        ryo_driver::check(package)
    };
    (Held { begun, go_on }, with_check(Box::new(check)))
}

impl Held {
    #[track_caller]
    fn begun(&self) -> String {
        self.begun.recv_timeout(PATIENCE).expect("a check begins")
    }
}

fn files() -> Files {
    Files::new(&[("ryo.toml", MANIFEST)])
}

/// Lets time pass in which the server has something to do, and shows that it
/// answers.
fn pass(client: &mut Client, time: Duration) {
    let until = Instant::now() + time;
    while Instant::now() < until {
        assert_eq!(client.get("x", Value::Null), Err(-32601));
    }
}

#[test]
fn nobody_waits_for_a_check() {
    let files = files();
    let uri = files.uri("a.ryo");
    let (held, mut client) = held();
    client.open(&uri, 1, "fn a() {}\n");
    assert_eq!(held.begun(), "fn a() {}\n");
    let about = json!({"textDocument": {"uri": uri}});
    let symbols = client.get("textDocument/documentSymbol", about).unwrap();
    assert_eq!(symbols[0]["name"], "a");
    assert!(client.published.is_empty());
    // Not even the end does.
    client.shut_down();
    assert!(client.published.is_empty());
    drop(held);
}

#[test]
fn there_is_one_check_at_a_time_and_the_next_has_the_newest_text() {
    let files = files();
    let uri = files.uri("a.ryo");
    let (held, mut client) = held();
    client.open(&uri, 1, "// 1\n");
    assert_eq!(held.begun(), "// 1\n");
    client.change(&uri, 2, "// 2\n");
    // Long after the next check would be due if there were none.
    pass(&mut client, Duration::from_millis(300));
    client.change(&uri, 3, "// 3\n");
    pass(&mut client, Duration::from_millis(1));
    assert!(held.begun.try_recv().is_err(), "two checks at once");
    held.go_on.send(()).unwrap();
    // What it found is published, though newer text has come.
    client.until("a list", |client| client.published.get(&uri).cloned());
    assert_eq!(client.published[&uri].version, Some(1));
    assert_eq!(held.begun(), "// 3\n");
    held.go_on.send(()).unwrap();
    client.until("the last version", |client| {
        (client.published[&uri].version == Some(3)).then_some(())
    });
    assert_eq!(client.lists(&uri).len(), 2);
    client.shut_down();
}

#[test]
fn typing_without_a_pause_does_not_put_a_check_off() {
    let files = files();
    let uri = files.uri("a.ryo");
    let mut client = with_check(Box::new(ryo_driver::check));
    client.open(&uri, 0, "");
    let begun = Instant::now();
    let mut version = 0;
    // There is never a pause of 50 ms, and yet there are lists.
    while client.lists(&uri).len() < 3 {
        assert!(begun.elapsed() < PATIENCE, "no check while somebody types");
        version += 1;
        client.change(&uri, version, &format!("// {version}\n"));
        pass(&mut client, Duration::from_millis(5));
    }
    client.shut_down();
}

#[test]
fn a_stream_of_requests_does_not_put_a_check_off() {
    let files = files();
    let uri = files.uri("a.ryo");
    let mut client = with_check(Box::new(ryo_driver::check));
    client.open(&uri, 1, &"fn a() { [1, 2].len() }\n".repeat(100));
    let about = json!({"textDocument": {"uri": uri}});
    let begun = Instant::now();
    // Asking takes less time than answering, so there is always something that
    // waits.
    while client.lists(&uri).is_empty() {
        assert!(begun.elapsed() < PATIENCE, "no check while somebody asks");
        client.ask("textDocument/documentSymbol", about.clone());
        client.catch_up();
    }
    client.shut_down();
}

#[test]
fn a_package_that_is_gone_has_no_outcome() {
    let files = files();
    let uri = files.uri("a.ryo");
    let (held, mut client) = held();
    client.open(&uri, 1, "fn a() -> Boat {}\n");
    held.begun();
    // The last document of the package is closed while it is checked, and opened
    // again. The package at that place is another one now.
    client.close(&uri);
    client.open(&uri, 2, "fn a() {}\n");
    pass(&mut client, Duration::from_millis(1));
    held.go_on.send(()).unwrap();
    assert_eq!(held.begun(), "fn a() {}\n");
    pass(&mut client, Duration::from_millis(1));
    assert!(client.published.is_empty(), "{}", client.transcript());
    held.go_on.send(()).unwrap();
    client.until("a list", |client| client.published.get(&uri).cloned());
    assert_eq!(client.lists(&uri).len(), 1);
    client.shut_down();
}

#[test]
fn after_shutdown_nothing_is_published() {
    let files = files();
    let uri = files.uri("a.ryo");
    let (held, mut client) = held();
    client.open(&uri, 1, "fn a() -> Boat {}\n");
    held.begun();
    assert_eq!(client.get("shutdown", Value::Null), Ok(Value::Null));
    held.go_on.send(()).unwrap();
    // The thread that checks has nothing left to do when it lets go of its end
    // of this, but it does so only when the server is gone.
    for _ in 0..200 {
        assert_eq!(client.get("x", Value::Null), Err(-32600));
    }
    assert!(client.published.is_empty(), "{}", client.transcript());
    client.notify("exit", Value::Null);
    assert_eq!(client.end().exit.unwrap(), Exit::Good);
}

/// What a check is told to do.
#[derive(Clone, Copy)]
enum Order {
    Check,
    Panic(&'static str),
    /// With a text that nothing is put into, which is another type.
    PanicPlainly,
    Fail,
}

#[test]
fn a_check_that_fails_is_shown_once_until_that_changes() {
    let files = files();
    let uri = files.uri("a.ryo");
    let (begin, begun) = channel();
    let (orders, order) = channel();
    let check = move |package: &dyn FileLayer| {
        let _ = begin.send(());
        match order.recv() {
            Ok(Order::Check) => ryo_driver::check(package),
            Ok(Order::Panic(why)) => panic!("{why}"),
            Ok(Order::PanicPlainly) => panic!("no more words"),
            Ok(Order::Fail) => Err(CheckError::PackageFile(io::Error::other("no luck"))),
            Err(_) => panic!("nothing is ordered"),
        }
    };
    let mut client = with_check(Box::new(check));
    let shown = |client: &Client| {
        let all = client.all.iter().map(|one| &one.message);
        let shown = all.filter(|one| one["method"] == "window/showMessage");
        let texts = shown.map(|one| {
            assert_eq!(one["params"]["type"], 1);
            one["params"]["message"].as_str().unwrap().to_owned()
        });
        texts.collect::<Vec<String>>()
    };
    // What each check does, and how many messages and lists there are after it.
    let steps = [
        (Order::Check, 0, 1),
        (Order::Panic("one"), 1, 1),
        (Order::Panic("one"), 1, 1),
        (Order::Panic("two"), 2, 1),
        (Order::Fail, 3, 1),
        (Order::Fail, 3, 1),
        (Order::Panic("one"), 4, 1),
        // After a success all is new.
        (Order::Check, 4, 2),
        (Order::Panic("one"), 5, 2),
        (Order::PanicPlainly, 6, 2),
        (Order::Check, 6, 3),
    ];
    let mut before = (0, 0);
    for (version, (order, messages, lists)) in (0..).zip(steps) {
        client.open(&uri, version, "fn a() -> Boat {}\n");
        // When a check begins, all has been said about the one before.
        begun.recv_timeout(PATIENCE).expect("a check begins");
        assert_eq!(client.get("x", Value::Null), Err(-32601));
        let all = shown(&client);
        assert_eq!((all.len(), client.lists(&uri).len()), before, "{all:?}");
        // What was published stays.
        assert_eq!(client.problems().len(), usize::from(version > 0));
        orders.send(order).unwrap();
        before = (messages, lists);
    }
    client.until("the last list", |client| {
        (client.lists(&uri).len() == 3).then_some(())
    });
    let all = shown(&client);
    let reasons = ["one", "two", "no luck", "one", "one", "no more words"];
    for (text, why) in all.iter().zip(reasons) {
        assert!(text.contains(why), "{all:?}");
    }
    client.shut_down();
}

#[test]
fn what_a_check_found_counts_after_the_next_one_failed() {
    let files = Files::new(&[("ryo.toml", MANIFEST), ("isle/ryo.toml", MANIFEST)]);
    // Each of the two packages says its name of the same file, until the text
    // makes the checker fall over the outer one.
    let check = |package: &dyn FileLayer| {
        let (name, who) = match package.read("isle/b.ryo") {
            Ok(text) if text.starts_with(b"// 2") => panic!("a mistake"),
            Ok(_) => ("isle/b.ryo", "outer"),
            Err(_) => ("b.ryo", "inner"),
        };
        let mut checked = ryo_driver::check(package)?;
        let file = checked.sources.find(name).unwrap();
        let one = Diagnostic::new(codes::NAM0006, Span::empty(file, 0), who);
        checked.diagnostics = vec![one];
        Ok(checked)
    };
    let mut client = with_check(Box::new(check));
    let (a, b) = (files.uri("a.ryo"), files.uri("isle/b.ryo"));
    client.open(&b, 1, "// 1\n");
    client.open(&a, 1, "");
    client.until("both have seen it", |client| {
        (client.published.get(&b)?.list.len() == 2).then_some(())
    });
    let before = client.lists(&b).len();
    client.change(&b, 2, "// 2\n");
    client.until("the inner one again", |client| {
        (client.lists(&b).len() > before).then_some(())
    });
    assert_eq!(client.count("window/showMessage"), 1);
    // The older text is behind one of the two, so its version is the one to say.
    let last = &client.published[&b];
    let messages = last.list.iter().map(|one| one["message"].as_str());
    let said: Vec<&str> = messages.map(Option::unwrap).collect();
    assert_eq!((said, last.version), (vec!["inner", "outer"], Some(1)));
    client.shut_down();
}

#[test]
fn a_place_in_the_library_has_no_uri() {
    let files = Files::new(&[("ryo.toml", MANIFEST), ("a.ryo", "fn a() {}\n")]);
    let check = |package: &dyn FileLayer| {
        let mut checked: Checked = ryo_driver::check(package)?;
        let own = checked.sources.find("a.ryo").unwrap();
        let assets = checked
            .sources
            .iter()
            .find(|one| one.name().ends_with(".sig"));
        let assets = assets.expect("the library has assets").id();
        let library = ".std/prelude/nothing.ryo";
        let library = checked.sources.add(library, "// nothing\n").unwrap();
        for file in [library, assets, own] {
            let place = |file| Span::empty(file, 3);
            let one = Diagnostic::new(codes::NAM0006, place(file), "here");
            let one = one.with_related(place(library), "in the library");
            let one = one.with_related(place(own), "in the file");
            checked
                .diagnostics
                .push(one.with_related(place(assets), "in the assets"));
        }
        Ok(checked)
    };
    let mut client = Client::with(move |input, console| serve(input, console, Box::new(check)));
    let related = json!({"publishDiagnostics": {"relatedInformation": true}});
    let root = files.uri("");
    client.initialize(json!({"capabilities": {"textDocument": related}, "rootUri": root}));
    let (a, manifest) = (files.uri("a.ryo"), files.uri("ryo.toml"));
    client.until("both files", |client| {
        (client.problems().len() == 2).then_some(())
    });
    let here = "NAM0006 0:0-0:0".to_owned();
    assert_eq!(client.problems()[&manifest], [here.clone(), here]);
    assert_eq!(client.problems()[&a], ["NAM0006 0:3-0:3"]);
    for list in [
        &client.published[&manifest].list,
        &client.published[&a].list,
    ] {
        for one in list {
            let place =
                json!({"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 3}});
            let expected =
                json!([{"location": {"uri": a, "range": place}, "message": "in the file"}]);
            assert_eq!(one["relatedInformation"], expected);
        }
    }
    client.shut_down();
}

#[test]
fn a_mistake_in_an_answer_costs_that_answer_alone() {
    let editor = Editor {
        encoding: Encoding::Utf16,
        children: false,
        related: false,
        watches: false,
        folders: Vec::new(),
    };
    let mut documents = Documents::default();
    documents.open("untitled:a".to_owned(), 1, "x".to_owned());
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut console = Console {
        out: &mut out,
        err: &mut err,
        color: false,
    };
    let mut server = Server {
        console: &mut console,
        jobs: channel().0,
        waiting: VecDeque::new(),
        documents,
        phase: Phase::Running {
            diagnostics: Diagnostics::new(&editor),
            client: editor.clone(),
            watched: false,
        },
    };
    let null = || Ok("null".to_owned());
    let mut about = |uri: &str, answer| server.about(uri, &editor, answer).unwrap();
    assert_eq!(
        about("untitled:a", |one, _| Ok(Some(one.text.to_string()))),
        Ok("x".to_owned())
    );
    assert_eq!(
        about("untitled:b", |_, _| panic!("nobody asks this")),
        null()
    );
    assert_eq!(about("untitled:a", |_, _| Ok(None)), null());
    let (code, _) = about("untitled:a", |_, _| panic!("a mistake")).unwrap_err();
    assert_eq!(code, -32603);
    // The formatter can say that it has made one. That goes to the log.
    assert_eq!(
        about("untitled:a", |_, _| Err("a comment is lost".to_owned())),
        null()
    );
    let out = String::from_utf8(out).unwrap();
    assert_eq!(out.matches("window/logMessage").count(), 1);
    assert!(
        out.contains("a comment is lost") && out.contains("\"type\":1"),
        "{out}"
    );
}
