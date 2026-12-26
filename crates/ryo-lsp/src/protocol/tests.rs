//! The loop and the thread that checks, with a check that the test holds in its
//! hand: it can take as long as it likes, find what it likes, or panic.

#[path = "../../tests/client/mod.rs"]
mod client;

use self::client::{Client, Files, PATIENCE, Received};
use super::documents::Documents;
use super::message::Client as Editor;
use super::{Phase, Server, serve};
use crate::diagnostics::Diagnostics;
use crate::diagnostics::check::Check;
use ryo_base::{Diagnostic, Encoding, Span, codes};
use ryo_driver::check::{CheckError, Checked, DiskLayer, FileLayer, check_at};
use ryo_driver::command::{Console, Exit};
use ryo_driver::deps::contents_hash;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io;
use std::path::Path;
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
    let check = move |package: &dyn FileLayer, root: &Path| {
        let text = package.read("a.ryo").unwrap_or_default();
        let _ = begin.send(String::from_utf8(text).unwrap());
        let _ = wait.recv();
        check_at(package, root)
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
    let mut client = with_check(Box::new(check_at));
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
    let mut client = with_check(Box::new(check_at));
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
    let check = move |package: &dyn FileLayer, root: &Path| {
        let _ = begin.send(());
        match order.recv() {
            Ok(Order::Check) => check_at(package, root),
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
    let check = |package: &dyn FileLayer, root: &Path| {
        let (name, who) = match package.read("isle/b.ryo") {
            Ok(text) if text.starts_with(b"// 2") => panic!("a mistake"),
            Ok(_) => ("isle/b.ryo", "outer"),
            Err(_) => ("b.ryo", "inner"),
        };
        let mut checked = check_at(package, root)?;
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
    client.until(
        "the inner one again, and the outer one's failure",
        |client| {
            let failed = client.count("window/showMessage") == 1;
            (failed && client.lists(&b).len() > before).then_some(())
        },
    );
    // The older text is behind one of the two, so its version is the one to say.
    let last = &client.published[&b];
    let messages = last.list.iter().map(|one| one["message"].as_str());
    let said: Vec<&str> = messages.map(Option::unwrap).collect();
    assert_eq!((said, last.version), (vec!["inner", "outer"], Some(1)));
    client.shut_down();
}

/// `ryo.toml` of a package that depends on `ui` beside it.
fn using() -> String {
    format!("{MANIFEST}\n[dependencies]\nui = {{ path = \"../ui\" }}\n")
}

/// Packages that depend on `ui`, which is one too, each without a lock.
fn beside(users: &[&str]) -> Files {
    let files = Files::new(&[]);
    put_beside(&files, "", users);
    files
}

/// The same below a directory, whose name ends with `/`.
fn put_beside(files: &Files, around: &str, users: &[&str]) {
    let ui = MANIFEST.replace("harbour", "ui");
    files.write(&format!("{around}ui/ryo.toml"), &ui);
    files.write(&format!("{around}ui/ui.ryo"), "// 1\n");
    for user in users {
        files.write(&format!("{around}{user}/ryo.toml"), &using());
        files.write(&format!("{around}{user}/main.ryo"), "");
    }
}

/// Where packages can lie: a program for repositories has work trees of its own.
const AROUND: [&str; 2] = ["", ".git/trees/"];

#[test]
fn what_changes_beside_a_package_while_it_is_checked_is_not_lost() {
    let files = beside(&["app"]);
    let (ended, all) = channel();
    let (go_on, wait) = channel();
    // All is read when it says so, and nobody has heard of it yet.
    let check = move |package: &dyn FileLayer, root: &Path| {
        let checked = check_at(package, root);
        let _ = ended.send(());
        let _ = wait.recv();
        checked
    };
    let mut client = with_check(Box::new(check));
    client.open(&files.uri("app/main.ryo"), 1, "");
    all.recv_timeout(PATIENCE).expect("the first check");
    files.write("ui/ui.ryo", "// 2\n");
    client.watched(&[&files.uri("ui/ui.ryo")]);
    pass(&mut client, Duration::from_millis(1));
    go_on.send(()).unwrap();
    all.recv_timeout(PATIENCE)
        .expect("a check of what it is now");
    go_on.send(()).unwrap();
    // Once is enough.
    pass(&mut client, Duration::from_millis(300));
    assert!(all.try_recv().is_err(), "a check of nothing new");
    client.shut_down();
}

#[test]
fn a_check_that_failed_is_done_again_if_something_changes_somewhere() {
    let files = beside(&["app"]);
    let (begin, begun) = channel();
    let (go_on, wait) = channel::<()>();
    let mut luck = false;
    let check = move |package: &dyn FileLayer, root: &Path| {
        let _ = begin.send(());
        let _ = wait.recv();
        match std::mem::replace(&mut luck, true) {
            true => check_at(package, root),
            false => Err(CheckError::PackageFile(io::Error::other("no luck"))),
        }
    };
    let mut client = with_check(Box::new(check));
    client.open(&files.uri("app/main.ryo"), 1, "");
    begun.recv_timeout(PATIENCE).expect("the first check");
    // It will not be known what the check would have read. But it reads nothing
    // of a tool, neither now nor later.
    let of_tools = ["ui/.git/index", "app/.DS_Store"].map(|one| files.uri(one));
    let of_tools = of_tools.each_ref().map(String::as_str);
    client.watched(&of_tools);
    pass(&mut client, Duration::from_millis(1));
    drop(go_on);
    client.until("the failure", |client| {
        (client.count("window/showMessage") == 1).then_some(())
    });
    client.watched(&of_tools);
    pass(&mut client, Duration::from_millis(300));
    assert!(begun.try_recv().is_err(), "a check for a tool");
    client.watched(&[&files.uri("ui/ui.ryo")]);
    begun.recv_timeout(PATIENCE).expect("a second one");
    client.until("a list", |client| {
        client.published.get(&files.uri("app/main.ryo")).cloned()
    });
    // Now it is.
    client.watched(&[&files.uri("elsewhere/a.ryo")]);
    pass(&mut client, Duration::from_millis(300));
    assert!(begun.try_recv().is_err(), "a check of nothing new");
    client.shut_down();
}

#[test]
fn what_changes_while_a_check_runs_that_then_fails_is_not_lost() {
    AROUND.iter().for_each(|one| changes_before_a_failure(one));
}

fn changes_before_a_failure(around: &str) {
    let files = Files::new(&[]);
    put_beside(&files, around, &["app"]);
    let (begin, begun) = channel();
    let (go_on, wait) = channel::<()>();
    let mut luck = false;
    let check = move |package: &dyn FileLayer, root: &Path| {
        let _ = begin.send(());
        let _ = wait.recv();
        match std::mem::replace(&mut luck, true) {
            true => check_at(package, root),
            false => Err(CheckError::PackageFile(io::Error::other("no luck"))),
        }
    };
    let mut client = with_check(Box::new(check));
    let main = files.uri(&format!("{around}app/main.ryo"));
    client.open(&main, 1, "");
    begun.recv_timeout(PATIENCE).expect("the first check");
    client.watched(&[&files.uri(&format!("{around}ui/ui.ryo"))]);
    pass(&mut client, Duration::from_millis(1));
    drop(go_on);
    client.until("a list", |client| client.published.get(&main).cloned());
    client.shut_down();
}

#[test]
fn typing_in_a_dependency_asks_for_nothing_but_that() {
    let files = beside(&["a", "b"]);
    let (begin, begun) = channel();
    let check = move |package: &dyn FileLayer, root: &Path| {
        let name = root.file_name().unwrap().to_str().unwrap().to_owned();
        let _ = begin.send(name);
        check_at(package, root)
    };
    let mut client = Client::with(|input, console| serve(input, console, Box::new(check)));
    let folders = ["a", "b"].map(|one| json!({"uri": files.uri(one), "name": one}));
    client.initialize(json!({"capabilities": {}, "workspaceFolders": folders}));
    let next = || begun.recv_timeout(PATIENCE).expect("a check begins");
    assert_eq!([next(), next()], ["a", "b"]);
    let ui = files.uri("ui/ui.ryo");
    client.open(&ui, 1, "// 1\n");
    assert_eq!(next(), "ui");
    client.change(&ui, 2, "// 2\n");
    assert_eq!(next(), "ui");
    pass(&mut client, Duration::from_millis(300));
    assert!(begun.try_recv().is_err(), "another check for a key pressed");
    // What is saved counts for all, and first for the one that somebody sees.
    files.write("ui/ui.ryo", "// 2\n");
    client.notify("textDocument/didSave", json!({"textDocument": {"uri": ui}}));
    assert_eq!([next(), next(), next()], ["ui", "a", "b"]);
    // What a program for repositories does there counts for nobody.
    client.watched(&[&files.uri("ui/.git/index"), &files.uri("ui/.DS_Store")]);
    pass(&mut client, Duration::from_millis(300));
    assert!(begun.try_recv().is_err(), "a check for a tool");
    // What the hash leaves out is nothing to those that use it.
    client.watched(&[&files.uri("ui/.ryo/deps/x")]);
    assert_eq!(next(), "ui");
    pass(&mut client, Duration::from_millis(300));
    assert!(begun.try_recv().is_err(), "a check of what does not count");
    // Any other file does, and so does the directory itself.
    client.watched(&[&files.uri("ui/logo.svg")]);
    assert_eq!([next(), next(), next()], ["ui", "a", "b"]);
    client.watched(&[&files.uri("ui")]);
    assert_eq!([next(), next(), next()], ["ui", "a", "b"]);
    client.shut_down();
}

/// A check that says of which package it is, and goes on when it is told to.
fn step_by_step() -> (Check, Receiver<String>, Sender<()>) {
    let (begin, begun) = channel();
    let (go_on, wait) = channel();
    let check = move |package: &dyn FileLayer, root: &Path| {
        let name = root.file_name().unwrap().to_str().unwrap().to_owned();
        let _ = begin.send(name);
        let _ = wait.recv();
        check_at(package, root)
    };
    (Box::new(check), begun, go_on)
}

#[test]
fn what_is_typed_goes_before_those_that_use_it() {
    let files = beside(&["a", "b"]);
    let (check, begun, go_on) = step_by_step();
    let mut client = Client::with(|input, console| serve(input, console, check));
    let folders = ["a", "b", "ui"].map(|one| json!({"uri": files.uri(one), "name": one}));
    client.initialize(json!({"capabilities": {}, "workspaceFolders": folders}));
    let next = |expected: &str| {
        assert_eq!(begun.recv_timeout(PATIENCE).unwrap(), expected);
    };
    for one in ["a", "b", "ui"] {
        next(one);
        go_on.send(()).unwrap();
    }
    let ui = files.uri("ui/ui.ryo");
    client.save(&ui);
    next("ui");
    client.open(&ui, 1, BOAT);
    pass(&mut client, Duration::from_millis(1));
    for one in ["ui", "a", "b"] {
        go_on.send(()).unwrap();
        next(one);
    }
    go_on.send(()).unwrap();
    client.shut_down();
}

#[test]
fn what_happens_while_a_package_is_checked_counts_if_it_uses_that() {
    let files = beside(&["app"]);
    let (check, begun, go_on) = step_by_step();
    let mut client = with_check(check);
    client.open(&files.uri("app/main.ryo"), 1, "");
    begun.recv_timeout(PATIENCE).expect("the first check");
    // Nobody knows yet what it reads. At its end it has read nothing of these.
    for one in ["elsewhere/a.log", "ui/.git/index", "ui/.ryo/new/a.ryo"] {
        client.watched(&[&files.uri(one)]);
    }
    pass(&mut client, Duration::from_millis(1));
    go_on.send(()).unwrap();
    pass(&mut client, Duration::from_millis(300));
    assert!(begun.try_recv().is_err(), "a check of nothing new");
    client.shut_down();
}

#[test]
fn what_happens_while_a_package_is_checked_counts_wherever_it_lies() {
    for around in AROUND {
        let files = Files::new(&[]);
        put_beside(&files, around, &["app"]);
        let (check, begun, go_on) = step_by_step();
        let mut client = with_check(check);
        client.open(&files.uri(&format!("{around}app/main.ryo")), 1, "");
        begun.recv_timeout(PATIENCE).expect("the first check");
        client.watched(&[&files.uri(&format!("{around}ui/ui.ryo"))]);
        pass(&mut client, Duration::from_millis(1));
        drop(go_on);
        begun
            .recv_timeout(PATIENCE)
            .expect("a check of what it is now");
        client.shut_down();
    }
}

#[test]
fn only_the_answer_that_it_watches_now_asks_for_a_check() {
    let files = beside(&["app"]);
    let (begin, begun) = channel();
    let check = move |package: &dyn FileLayer, root: &Path| {
        let _ = begin.send(());
        check_at(package, root)
    };
    let mut client = Client::with(|input, console| serve(input, console, Box::new(check)));
    client.polite = false;
    let can = json!({"dynamicRegistration": true, "relativePatternSupport": true});
    let can = json!({"workspace": {"didChangeWatchedFiles": can}});
    let folder = json!({"uri": files.uri("app"), "name": "app"});
    client.initialize(json!({"capabilities": can, "workspaceFolders": [folder]}));
    client.until("that it is to watch", |client| {
        let is_it = |one: &Received| one.message["id"] == "ryo-watch-1";
        client.all.iter().any(is_it).then_some(())
    });
    begun.recv_timeout(PATIENCE).expect("the first check");
    let mut answers = |ids: &[&str]| {
        for id in ids {
            client.send(&json!({"jsonrpc": "2.0", "id": id, "result": null}));
        }
        pass(&mut client, Duration::from_millis(300));
        begun.try_iter().count()
    };
    assert_eq!(answers(&["ryo-watch", "ryo-watch-7", "ryo-unwatch-1"]), 0);
    assert_eq!(answers(&["ryo-watch-1"]), 1);
    assert_eq!(answers(&["ryo-watch-1"]), 0);
    client.shut_down();
}

#[test]
fn a_list_of_two_texts_has_no_version() {
    let files = beside(&["app"]);
    files.write("ui/ui.ryo", BOAT);
    let hash = contents_hash(&DiskLayer::new(files.path("ui"))).unwrap();
    let entry = format!("name = \"ui\"\npath = \"../ui\"\nhash = \"sha256:{hash}\"\n");
    files.write(
        "app/ryo.lock",
        &format!("version = 1\n\n[[package]]\n{entry}"),
    );
    let (check, begun, go_on) = step_by_step();
    let mut client = with_check(check);
    let next = |expected: &str| {
        assert_eq!(begun.recv_timeout(PATIENCE).unwrap(), expected);
    };
    client.open(&files.uri("app/main.ryo"), 1, "");
    next("app");
    go_on.send(()).unwrap();
    let ui = files.uri("ui/ui.ryo");
    client.open(&ui, 1, "");
    next("ui");
    go_on.send(()).unwrap();
    client.until("the first text", |client| {
        let one = client.published.get(&ui)?;
        (one.version == Some(1) && one.list.is_empty()).then_some(())
    });
    // The application is checked while the text becomes that of the file. What it
    // finds is right for it, but the last check of the package itself was given
    // the first one.
    client.watched(&[&files.uri("app/ryo.toml")]);
    next("app");
    client.change(&ui, 2, BOAT);
    pass(&mut client, Duration::from_millis(1));
    go_on.send(()).unwrap();
    client.until("what the application has found", |client| {
        let one = client.published.get(&ui)?;
        (one.version.is_none() && one.list.len() == 1).then_some(())
    });
    next("ui");
    go_on.send(()).unwrap();
    client.until("both of one text", |client| {
        let one = client.published.get(&ui)?;
        (one.version == Some(2) && one.list.len() == 1).then_some(())
    });
    client.shut_down();
}

/// A package with a dependency inside of it.
fn around_isle() -> Files {
    let isle = MANIFEST.replace("harbour", "isle");
    let around = format!("{MANIFEST}\n[dependencies]\nisle = {{ path = \"isle\" }}\n");
    Files::new(&[
        ("ryo.toml", &around),
        ("a.ryo", ""),
        ("isle/ryo.toml", &isle),
        ("isle/c.ryo", "fn c() {}\n"),
    ])
}

const BOAT: &str = "fn c() -> Boat {}\n";

/// Waits for the one diagnostic of `BOAT` in version 1 of its document.
#[track_caller]
fn sees_boat(client: &mut Client, uri: &str) {
    client.until("the mistake that is typed", |client| {
        let one = client.published.get(uri)?;
        (one.version == Some(1) && one.list.len() == 1).then_some(())
    });
}

#[test]
fn a_dependency_inside_of_the_package_costs_one_check() {
    let files = around_isle();
    let (check, begun, go_on) = step_by_step();
    let mut client = with_check(check);
    let is_isle = || begun.recv_timeout(PATIENCE).expect("a check") == "isle";
    let c = files.uri("isle/c.ryo");
    client.open(&c, 1, "");
    client.open(&files.uri("a.ryo"), 1, "");
    // Which one is a dependency is found out by the first check of the package
    // around, so that is done twice.
    let first = [is_isle(), go(&go_on, &is_isle), go(&go_on, &is_isle)];
    assert_eq!(first, [true, false, false]);
    go_on.send(()).unwrap();
    // Later it is known, and what is typed there meanwhile is nothing to it.
    client.watched(&[&files.uri("a.ryo")]);
    assert!(!is_isle());
    client.change(&c, 2, BOAT);
    pass(&mut client, Duration::from_millis(1));
    assert!(go(&go_on, &is_isle));
    go_on.send(()).unwrap();
    client.until("the last version", |client| {
        (client.published.get(&c)?.version == Some(2)).then_some(())
    });
    pass(&mut client, Duration::from_millis(300));
    assert!(begun.try_recv().is_err(), "a check of nothing new");
    client.shut_down();
}

/// Lets the check go on that is waiting, and says what the next one is.
fn go<T>(go_on: &Sender<()>, next: &impl Fn() -> T) -> T {
    go_on.send(()).unwrap();
    next()
}

/// Waits until the first check is over: that it left something out is said then.
/// Before, it still looks at the disk for the dependencies.
#[track_caller]
fn first_ends(client: &mut Client) {
    client.until("the end of the first check", |client| {
        (client.count("window/logMessage") == 1).then_some(())
    });
}

#[test]
fn what_is_typed_in_a_dependency_counts_if_it_is_none_any_more() {
    let files = around_isle();
    let (ended, all) = channel();
    let (go_on, wait) = channel();
    let check = move |package: &dyn FileLayer, root: &Path| {
        let checked = check_at(package, root);
        let _ = ended.send(());
        let _ = wait.recv();
        checked
    };
    let mut client = with_check(Box::new(check));
    client.open(&files.uri("a.ryo"), 1, "");
    all.recv_timeout(PATIENCE).expect("the first check");
    go_on.send(()).unwrap();
    first_ends(&mut client);
    files.remove("isle/ryo.toml");
    client.watched(&[&files.uri("isle/ryo.toml")]);
    all.recv_timeout(PATIENCE).expect("a check without it");
    // The last check that has ended says that this is one of a dependency.
    let c = files.uri("isle/c.ryo");
    client.open(&c, 1, BOAT);
    pass(&mut client, Duration::from_millis(1));
    go_on.send(()).unwrap();
    all.recv_timeout(PATIENCE)
        .expect("a check of what is typed");
    go_on.send(()).unwrap();
    sees_boat(&mut client, &c);
    pass(&mut client, Duration::from_millis(300));
    assert!(all.try_recv().is_err(), "a check of nothing new");
    client.shut_down();
}

#[test]
fn what_is_typed_in_a_dependency_counts_if_the_check_then_fails() {
    let files = around_isle();
    let (ended, all) = channel();
    let (go_on, wait) = channel();
    let mut number = 0;
    let check = move |package: &dyn FileLayer, root: &Path| {
        number += 1;
        let checked = match number {
            2 => Err(CheckError::PackageFile(io::Error::other("no luck"))),
            _ => check_at(package, root),
        };
        let _ = ended.send(());
        let _ = wait.recv();
        checked
    };
    let mut client = with_check(Box::new(check));
    client.open(&files.uri("a.ryo"), 1, "");
    all.recv_timeout(PATIENCE).expect("the first check");
    go_on.send(()).unwrap();
    first_ends(&mut client);
    files.remove("isle/ryo.toml");
    client.watched(&[&files.uri("isle/ryo.toml")]);
    all.recv_timeout(PATIENCE).expect("one that will fail");
    let c = files.uri("isle/c.ryo");
    client.open(&c, 1, BOAT);
    pass(&mut client, Duration::from_millis(1));
    // From here on none waits. The next one may read all twice, since the last
    // that got to its end has another idea of what is a dependency.
    drop(go_on);
    sees_boat(&mut client, &c);
    client.shut_down();
}

#[test]
fn what_is_typed_in_a_dependency_counts_after_a_check_that_failed() {
    let files = around_isle();
    let mut number = 0;
    let check = move |package: &dyn FileLayer, root: &Path| {
        number += 1;
        match number {
            2 => Err(CheckError::PackageFile(io::Error::other("no luck"))),
            _ => check_at(package, root),
        }
    };
    let mut client = with_check(Box::new(check));
    client.open(&files.uri("a.ryo"), 1, "");
    first_ends(&mut client);
    files.remove("isle/ryo.toml");
    client.watched(&[&files.uri("isle/ryo.toml")]);
    client.until("the failure", |client| {
        (client.count("window/showMessage") == 1).then_some(())
    });
    let c = files.uri("isle/c.ryo");
    client.open(&c, 1, BOAT);
    sees_boat(&mut client, &c);
    client.shut_down();
}

#[test]
fn a_place_in_the_library_has_no_uri() {
    let files = Files::new(&[("ryo.toml", MANIFEST), ("a.ryo", "fn a() {}\n")]);
    let check = |package: &dyn FileLayer, root: &Path| {
        let mut checked: Checked = check_at(package, root)?;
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
        watches_directories: false,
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
            diagnostics: Box::new(Diagnostics::new(&editor)),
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
