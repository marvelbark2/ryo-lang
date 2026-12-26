//! Plays sessions: scripts of what an editor sends, and what it has to get.
//!
//! A case of the conformance suite cannot say what an editor does, so a session
//! is a file `session.jsonl` beside `case.toml` in
//! `conformance/29-tools/lsp/<name>/`, which the suite passes over. The sessions
//! there are written by somebody who does not know this server. More of them
//! are in `crates/ryo-lsp/tests/sessions/<name>/`, one at least for each key.
//!
//! The player copies `package/` of the case to a temporary directory, adds
//! nothing to it, and starts [`ryo_lsp::serve`]. Then it goes through the lines.
//! Each is an object with one key; empty lines and lines that begin with `//`
//! are passed over. In every string `$ROOT` stands for the URI of the directory,
//! without a slash at its end. All but `A-Z a-z 0-9 - . _ ~ /` is
//! percent-encoded in that.
//!
//! | Key | Value | What the player does |
//! |---|---|---|
//! | `send` | A message without `jsonrpc` | Sends it |
//! | `bytes` | A string | Sends it as it is, without a header |
//! | `answer` | `{"id":1,"result":…}` or `{"id":1,"error":-32601}` | Takes the first answer with this `id`, which can be `null`, that no line has taken, reading on if there is none yet, and compares |
//! | `notified` | A method | Reads on until the server has sent one since the last `send` or `bytes` |
//! | `diagnostics` | `{"$ROOT/a.ryo":["NAM0007 2:6-2:11"]}` | Reads on until this is published: see below |
//! | `write` | `{"a.ryo":"text"}` | Writes files, and the directories they need. The server is told nothing |
//! | `remove` | `"a.ryo"` | Removes a file or a directory |
//! | `end` | 0, 1 or 2 | Closes the input, and compares the exit code. What is published has to be what the last `diagnostics` said, if there was one. This is the last line |
//!
//! `diagnostics` names every URI with a list that is not empty. An entry is
//! `code startLine:startCharacter-endLine:endCharacter`, as it was published:
//! from 0, in units of the encoding that the server chose, in the order of the
//! list. Besides, every open document with a path has to be published with the
//! `version` of the last `didOpen` or `didChange` that the server takes.
//! One with a `range` it does not take.
//!
//! In a `result`, objects may hold members that the line does not name. All else
//! is equal. Reading on ends after 20 s, and shows what came. What was read is
//! kept, so the order of the lines need not be that of the messages. A request
//! of the server is answered at once, with `null`.
//!
//! The player asserts by itself that
//!
//! - every message has a right frame (`client`);
//! - each `send` with a `method` and a string or an integer as `id` got exactly
//!   one answer, if it came before the end of the server;
//! - every other answer, such as one with the `id` `null` or to a request inside
//!   `bytes`, was taken by an `answer` line.
//!
//! So each request of a session has an `id` of its own, the versions of a
//! document only rise, also when it is opened again, and a request that the
//! session cancels has no `answer` line: whether that comes in time is chance.
//!
//! To know what the server has seen, the player reads what it sends as a server
//! would ([`Sent`]). It shares no code with the server.

mod client;

use client::{Client, Files, PATIENCE, is_answer};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs};

/// What went to the server, read the way it reads it.
#[derive(Debug, Default)]
struct Sent {
    /// The part of the stream that is no whole frame yet.
    rest: Vec<u8>,
    /// Whether the server has read its last message.
    over: bool,
    /// Whether it has answered `initialize`, and was not shut down yet.
    running: bool,
    /// The open documents by their paths: the URI of the last `didOpen`, and the
    /// last version.
    open: BTreeMap<String, (String, i64)>,
}

impl Sent {
    /// Whether a message could begin here, and would be read.
    fn is_between(&self) -> bool {
        !self.over && self.rest.is_empty()
    }

    fn take(&mut self, bytes: &[u8]) {
        self.rest.extend_from_slice(bytes);
        while !self.over {
            let end = self.rest.windows(4).position(|four| four == b"\r\n\r\n");
            let Some(end) = end else {
                return;
            };
            let header = String::from_utf8_lossy(&self.rest[..end]).into_owned();
            let mut lengths = header.split("\r\n").filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                let is_it = name.eq_ignore_ascii_case("content-length");
                is_it.then(|| value.trim().parse::<usize>().ok())
            });
            let (Some(Some(length)), None) = (lengths.next(), lengths.next()) else {
                self.over = true;
                return;
            };
            if self.rest.len() < end + 4 + length {
                return;
            }
            let message = self.rest.drain(..end + 4 + length).skip(end + 4);
            let message: Vec<u8> = message.collect();
            if let Ok(message) = serde_json::from_slice(&message) {
                self.message(&message);
            }
        }
    }

    fn message(&mut self, message: &Value) {
        let params = &message["params"];
        let document = &params["textDocument"];
        let version = document["version"].as_i64();
        let uri = document["uri"].as_str();
        // With an `id` that is none, such as `null`, it is refused whole.
        let id = message.get("id");
        if id.is_some_and(|id| !id.is_string() && !id.is_i64() && !id.is_u64()) {
            return;
        }
        let is_request = id.is_some();
        match (message["method"].as_str(), is_request) {
            (Some("initialize"), true) => self.running |= params["capabilities"].is_object(),
            (Some("shutdown"), true) => self.running = false,
            (Some("exit"), false) => self.over = true,
            _ if !self.running => {}
            (Some("textDocument/didOpen"), false) => {
                if let (Some(uri), Some(version), true) =
                    (uri, version, document["text"].is_string())
                    && let Some(path) = path(uri)
                {
                    self.open.insert(path, (uri.to_owned(), version));
                }
            }
            (Some("textDocument/didChange"), false) => {
                let whole = |one: &Value| one["text"].is_string() && one["range"].is_null();
                let changes = params["contentChanges"].as_array();
                let fits = changes.is_some_and(|all| all.iter().all(whole));
                if let (Some(uri), Some(version), true) = (uri, version, fits)
                    && let Some(path) = path(uri)
                    && let Some(open) = self.open.get_mut(&path)
                {
                    open.1 = version;
                }
            }
            (Some("textDocument/didClose"), false) => {
                if let Some(path) = uri.and_then(path) {
                    self.open.remove(&path);
                }
            }
            _ => {}
        }
    }
}

/// The path that a URI stands for, if it is that of a file here.
fn path(uri: &str) -> Option<String> {
    let rest = uri
        .get(..5)
        .filter(|scheme| scheme.eq_ignore_ascii_case("file:"));
    let rest = uri[rest?.len()..].split(['?', '#']).next()?;
    let path = match rest.strip_prefix("//") {
        Some(rest) => {
            let (host, _) = rest.split_once('/')?;
            let here = host.is_empty() || host.eq_ignore_ascii_case("localhost");
            here.then(|| &rest[host.len()..])?
        }
        None => rest,
    };
    let mut bytes = Vec::new();
    let mut parts = path.split('%');
    bytes.extend(parts.next()?.bytes());
    for part in parts {
        let digits = part
            .get(..2)
            .filter(|two| two.bytes().all(|one| one.is_ascii_hexdigit()));
        bytes.push(u8::from_str_radix(digits?, 16).ok()?);
        bytes.extend(part[2..].bytes());
    }
    let path = String::from_utf8(bytes).ok()?;
    if !path.starts_with('/') || path.contains('\0') {
        return None;
    }
    let mut names = Vec::new();
    for name in path.split('/').filter(|name| !matches!(*name, "" | ".")) {
        if name == ".." {
            names.pop();
        } else {
            names.push(name);
        }
    }
    (!names.is_empty()).then(|| format!("/{}", names.join("/")))
}

/// A session that is being played.
struct Player {
    client: Client,
    files: Files,
    patience: Duration,
    sent: Sent,
    /// Which of the messages that came are answers that a line has taken.
    taken: Vec<usize>,
    /// The ids of the requests of `send` lines.
    asked: Vec<Value>,
    /// How many messages had come at the last `send` or `bytes`.
    mark: usize,
    /// How many of the messages that came the player has looked at, to answer
    /// the requests among them.
    looked: usize,
    /// What the last `diagnostics` said.
    published: Option<BTreeMap<String, Vec<String>>>,
}

/// Whether `found` is what a line says: an object may have members that the
/// line does not name.
fn fits(expected: &Value, found: &Value) -> bool {
    match (expected, found) {
        (Value::Object(expected), Value::Object(found)) => expected
            .iter()
            .all(|(name, one)| found.get(name).is_some_and(|found| fits(one, found))),
        (Value::Array(expected), Value::Array(found)) => {
            let pairs = expected.iter().zip(found);
            expected.len() == found.len() && pairs.into_iter().all(|(one, found)| fits(one, found))
        }
        _ => expected == found,
    }
}

/// Puts the URI of the directory in place of `$ROOT` in every string.
fn with_root(value: &Value, root: &str) -> Value {
    match value {
        Value::String(text) => Value::String(text.replace("$ROOT", root)),
        Value::Array(all) => all.iter().map(|one| with_root(one, root)).collect(),
        Value::Object(all) => {
            let one = |(name, one): (&String, &Value)| {
                (name.replace("$ROOT", root), with_root(one, root))
            };
            Value::Object(all.iter().map(one).collect())
        }
        other => other.clone(),
    }
}

impl Player {
    /// Reads on until `found` gives something, and answers what the server asks
    /// meanwhile.
    fn wait<T>(&mut self, mut found: impl FnMut(&Player) -> Option<T>) -> Result<T, String> {
        let until = std::time::Instant::now() + self.patience;
        loop {
            self.reply();
            if let Some(found) = found(self) {
                return Ok(found);
            }
            if !self.client.step(until) {
                let why = if self.client.over {
                    "the server has ended"
                } else {
                    "nothing more came"
                };
                return Err(format!(
                    "{why}. This is what did:\n{}",
                    self.client.transcript()
                ));
            }
        }
    }

    /// Answers the requests that have come, unless that would end up in the
    /// middle of a message.
    fn reply(&mut self) {
        while self.sent.is_between() && self.looked < self.client.all.len() {
            let message = &self.client.all[self.looked].message;
            let id = message.get("id").filter(|_| !is_answer(message));
            let answer = id.map(|id| json!({"jsonrpc": "2.0", "id": id, "result": null}));
            self.looked += 1;
            if let Some(answer) = answer {
                self.put(&client::framed(&answer));
            }
        }
    }

    fn put(&mut self, bytes: &[u8]) {
        self.sent.take(bytes);
        self.client.bytes(bytes);
    }

    /// Everything until here was there before what comes next.
    fn mark(&mut self) {
        self.client.catch_up();
        self.reply();
        self.mark = self.client.all.len();
    }

    /// Whether what is published is this, and new enough.
    fn is_published(&self, expected: &BTreeMap<String, Vec<String>>) -> bool {
        let new = |(uri, version): &(String, i64)| {
            let published = self.client.published.get(uri);
            published.is_some_and(|one| one.version == Some(*version))
        };
        self.client.problems() == *expected && self.sent.open.values().all(new)
    }

    /// Does what a line says. Whether it was the last.
    fn line(&mut self, key: &str, value: &Value) -> Result<bool, String> {
        match key {
            "send" => {
                let mut message = value.clone();
                let members = message.as_object_mut().ok_or("a message is an object")?;
                members.insert("jsonrpc".to_owned(), json!("2.0"));
                self.mark();
                let id = value
                    .get("id")
                    .filter(|id| id.is_string() || id.is_i64() || id.is_u64());
                if let Some(id) =
                    id.filter(|_| value["method"].is_string() && self.sent.is_between())
                {
                    if self.asked.contains(id) {
                        return Err(format!("the id {id} was there before"));
                    }
                    self.asked.push(id.clone());
                }
                self.put(&client::framed(&message));
            }
            "bytes" => {
                let bytes = value.as_str().ok_or("the bytes are a string")?;
                self.mark();
                self.put(bytes.as_bytes());
            }
            "answer" => {
                let id = value.get("id").ok_or("an answer has an id")?;
                let place = self.wait(|player| {
                    let all = player.client.all.iter().enumerate();
                    let mut free = all.filter(|(place, one)| {
                        let message = &one.message;
                        is_answer(message) && message["id"] == *id && !player.taken.contains(place)
                    });
                    free.next().map(|(place, _)| place)
                })?;
                self.taken.push(place);
                let found = &self.client.all[place].message;
                let right = match (value.get("result"), value.get("error")) {
                    (Some(result), None) => {
                        found.get("result").is_some_and(|found| fits(result, found))
                    }
                    (None, Some(code)) => found
                        .get("error")
                        .is_some_and(|error| error["code"] == *code),
                    _ => return Err("an answer has a `result` or an `error`".to_owned()),
                };
                if !right {
                    return Err(format!("the answer is another: {found}"));
                }
            }
            "notified" => {
                let method = value.as_str().ok_or("a method is a string")?;
                self.wait(|player| {
                    let new = &player.client.all[player.mark..];
                    let mut methods = new.iter().map(|one| &one.message["method"]);
                    methods.any(|one| one == method).then_some(())
                })?;
            }
            "diagnostics" => {
                let expected: BTreeMap<String, Vec<String>> =
                    serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
                let expected = expected.into_iter().filter(|(_, list)| !list.is_empty());
                let expected: BTreeMap<String, Vec<String>> = expected.collect();
                let read = self.wait(|player| player.is_published(&expected).then_some(()));
                read.map_err(|why| {
                    let found = self.client.problems();
                    format!(
                        "published is {found:#?}\nopen is {:#?}\n{why}",
                        self.sent.open
                    )
                })?;
                self.published = Some(expected);
            }
            "write" => {
                let files = value.as_object().ok_or("files are an object")?;
                for (name, text) in files {
                    let text = text.as_str().ok_or("a text is a string")?;
                    self.files.write(name, text);
                }
            }
            "remove" => {
                let name = value.as_str().ok_or("a file is a string")?;
                let path = self.files.path(name);
                let removed = match path.is_dir() {
                    true => fs::remove_dir_all(path),
                    false => fs::remove_file(path),
                };
                removed.map_err(|error| format!("{name}: {error}"))?;
            }
            "end" => {
                let ended = self.client.end();
                let exit = ended.exit.map_err(|error| error.to_string())?;
                if Some(u64::from(exit.code())) != value.as_u64() {
                    let (code, err) = (exit.code(), &ended.err);
                    return Err(format!("the server ended with {code}, and said {err:?}"));
                }
                self.look_back()?;
                return Ok(true);
            }
            key => return Err(format!("there is no key `{key}`")),
        }
        Ok(false)
    }

    /// What has to be so at the end of every session.
    fn look_back(&self) -> Result<(), String> {
        let all = &self.client.all;
        if let Some(published) = &self.published
            && self.client.problems() != *published
        {
            let found = self.client.problems();
            return Err(format!(
                "at the end other diagnostics are published: {found:#?}"
            ));
        }
        for id in &self.asked {
            let is_it = |message: &Value| is_answer(message) && message["id"] == *id;
            let answers = all.iter().filter(|one| is_it(&one.message)).count();
            if answers != 1 {
                return Err(format!("the request {id} got {answers} answers"));
            }
        }
        for (place, one) in all.iter().enumerate() {
            let message = &one.message;
            let known = self.asked.contains(&message["id"]) || self.taken.contains(&place);
            if is_answer(message) && !known {
                return Err(format!("no line has taken this answer: {message}"));
            }
        }
        Ok(())
    }
}

/// Plays a session over these files. `patience` is how long each line waits for
/// what it wants.
fn play(files: Files, session: &str, patience: impl Fn(&str) -> Duration) -> Result<(), String> {
    let mut client = Client::with(ryo_lsp::serve);
    client.polite = false;
    let root = files.uri("");
    let mut player = Player {
        client,
        files,
        patience: PATIENCE,
        sent: Sent::default(),
        taken: Vec::new(),
        asked: Vec::new(),
        mark: 0,
        looked: 0,
        published: None,
    };
    let mut over = false;
    for (number, line) in session.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with("//") {
            continue;
        }
        let at = |why: String| format!("line {}: {line}\n{why}", number + 1);
        if over {
            return Err(at("`end` is the last line".to_owned()));
        }
        let read: Value = serde_json::from_str(line).map_err(|error| at(error.to_string()))?;
        let read = with_root(&read, &root);
        let members = read.as_object().filter(|members| members.len() == 1);
        let one = members.and_then(|members| members.iter().next());
        let (key, value) = one.ok_or_else(|| at("a line is an object with one key".to_owned()))?;
        player.patience = patience(line);
        over = player.line(key, value).map_err(at)?;
    }
    match over {
        true => Ok(()),
        false => Err("there is no `end`".to_owned()),
    }
}

/// Copies a directory with everything in it.
fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("a directory");
    for entry in fs::read_dir(from).expect("a directory") {
        let entry = entry.expect("an entry");
        let to = to.join(entry.file_name());
        match entry.file_type().expect("a type").is_dir() {
            true => copy(&entry.path(), &to),
            false => drop(fs::copy(entry.path(), &to).expect("a file")),
        }
    }
}

/// Plays every session of a directory, and gives how many there are.
fn play_all(directory: &Path) -> usize {
    let entries = fs::read_dir(directory).expect("a directory");
    let entries = entries.map(|entry| entry.expect("an entry").path());
    let mut cases: Vec<PathBuf> = entries.filter(|path| path.is_dir()).collect();
    cases.sort();
    let mut wrong = Vec::new();
    for case in &cases {
        let name = case.file_name().expect("a name").display();
        let files = Files::new(&[]);
        copy(&case.join("package"), &files.path(""));
        let played = match fs::read_to_string(case.join("session.jsonl")) {
            Ok(session) => play(files, &session, |_| PATIENCE),
            Err(error) => Err(format!("there is no `session.jsonl`: {error}")),
        };
        if let Err(why) = played {
            wrong.push(format!("== {name}\n{why}\n"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {}:\n{}",
        wrong.len(),
        cases.len(),
        wrong.concat()
    );
    cases.len()
}

fn crate_directory() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn the_sessions_of_the_suite() {
    let directory = crate_directory().join("../../conformance/29-tools/lsp");
    if directory.is_dir() {
        let played = play_all(&directory);
        assert!(
            played > 0,
            "there is a directory for sessions, and no session in it"
        );
        println!("{played} sessions of the suite");
    }
}

#[test]
fn the_sessions_beside_this_player() {
    let played = play_all(&crate_directory().join("tests/sessions"));
    println!("{played} sessions");
    assert!(played >= 8, "one at least for each key");
}

/// A session that ends as it should, but for the lines that are put in after
/// `initialized`.
fn with_lines(lines: &str) -> String {
    let start = r#"
// A line that is passed over, and an empty one:

{"send":{"id":1,"method":"initialize","params":{"capabilities":{},"rootUri":"$ROOT"}}}
{"answer":{"id":1,"result":{"serverInfo":{"name":"ryo"}}}}
{"send":{"method":"initialized","params":{}}}
"#;
    let end = r#"
{"send":{"id":"last","method":"shutdown"}}
{"send":{"method":"exit"}}
{"end":0}
"#;
    [start, lines, end].concat()
}

fn harbour() -> Files {
    Files::new(&[
        (
            "ryo.toml",
            "[package]\nname = \"harbour\"\nedition = \"1\"\nkind = \"lib\"\n",
        ),
        ("a.ryo", "fn a() -> Nowhere {}\n"),
    ])
}

#[test]
fn a_session_that_says_something_wrong_is_found_out() {
    // What has to come may take its time. Only the last of the lines does not wait
    // long, if what it wants never comes.
    let played = |lines: &str, never: bool| {
        let last = lines.lines().last();
        play(harbour(), &with_lines(lines), |line| {
            match never && Some(line) == last {
                true => Duration::from_millis(500),
                false => PATIENCE,
            }
        })
    };
    let right = r#"{"diagnostics":{"$ROOT/a.ryo":["NAM0006 0:10-0:17"]}}"#;
    assert_eq!(played(right, false), Ok(()));
    let unknown = r#"{"send":{"id":2,"method":"x"}}"#;
    let null = r#"{"send":{"id":null,"method":"x"}}"#;
    for (lines, why) in [
        // The wrong list, and no list where there is one.
        (
            &*format!(
                "{right}\n{}",
                r#"{"diagnostics":{"$ROOT/a.ryo":["NAM0006 0:10-0:18"]}}"#
            ),
            "published is",
        ),
        (
            &format!("{right}\n{}", r#"{"diagnostics":{}}"#),
            "published is",
        ),
        // The wrong answer, one that never comes, and one that nobody took.
        (
            &format!("{unknown}\n{}", r#"{"answer":{"id":2,"error":-32600}}"#),
            "is another",
        ),
        (
            &format!("{unknown}\n{}", r#"{"answer":{"id":2,"result":null}}"#),
            "is another",
        ),
        (r#"{"answer":{"id":2,"result":null}}"#, "nothing more came"),
        (null, "no line has taken"),
        (&format!("{unknown}\n{unknown}"), "was there before"),
        (r#"{"notified":"window/showMessage"}"#, "nothing more came"),
        // What was published before the last message does not count.
        (
            &format!(
                "{right}\n{unknown}\n{}",
                r#"{"notified":"textDocument/publishDiagnostics"}"#
            ),
            "nothing more came",
        ),
        (r#"{"remove":"b.ryo"}"#, "b.ryo"),
        (r#"{"end":0}"#, "ended with 1"),
        (r#"{"end":1}"#, "is the last line"),
        (r#"{"play":1}"#, "there is no key"),
        (r#"{"write":{},"end":0}"#, "one key"),
        ("nonsense", "expected"),
    ] {
        let never = ["published is", "nothing more came"].contains(&why);
        let found = played(lines, never).expect_err(lines);
        assert!(found.contains(why), "{lines}: {found}");
    }
    // Without the last line.
    let session = with_lines(right).replace(r#"{"end":0}"#, "");
    assert_eq!(
        play(harbour(), &session, |_| PATIENCE),
        Err("there is no `end`".to_owned())
    );
}

#[test]
fn the_player_compares_as_it_says() {
    let fits = |expected: Value, found: Value| fits(&expected, &found);
    assert!(fits(
        json!({"a": [{"b": 1}]}),
        json!({"a": [{"b": 1, "c": 2}], "d": null})
    ));
    assert!(!fits(json!({"a": null}), json!({})));
    assert!(!fits(json!([1]), json!([1, 2])));
    assert!(!fits(json!([]), json!(null)));
    assert!(fits(json!(null), json!(null)));
}

#[test]
fn the_player_knows_what_the_server_has_read() {
    let mut sent = Sent::default();
    let open = |uri: &str, version: i64| {
        let document = json!({"uri": uri, "version": version, "text": ""});
        json!({"method": "textDocument/didOpen", "params": {"textDocument": document}})
    };
    // Before `initialize` nothing is taken.
    sent.take(&client::framed(&open("file:///w/a.ryo", 1)));
    assert!(sent.open.is_empty() && sent.is_between());
    let initialize = json!({"id": 1, "method": "initialize", "params": {"capabilities": {}}});
    let stream = client::framed(&initialize);
    sent.take(&stream[..20]);
    assert!(!sent.is_between());
    sent.take(&stream[20..]);
    sent.take(&client::framed(&open("file:///w/x/../%61.ryo", 1)));
    sent.take(&client::framed(&open("untitled:a", 1)));
    let expected = ("file:///w/x/../%61.ryo".to_owned(), 1);
    assert_eq!(
        sent.open.clone().into_iter().collect::<Vec<_>>(),
        [("/w/a.ryo".to_owned(), expected)]
    );
    let change = |version: i64, change: Value| {
        let document = json!({"uri": "file://localhost/w/a.ryo", "version": version});
        let params = json!({"textDocument": document, "contentChanges": [change]});
        client::framed(&json!({"method": "textDocument/didChange", "params": params}))
    };
    sent.take(&change(2, json!({"text": ""})));
    sent.take(&change(3, json!({"text": "", "range": {}})));
    assert_eq!(sent.open["/w/a.ryo"].1, 2);
    // What has no `id` that counts shuts nothing down.
    sent.take(&client::framed(&json!({"id": null, "method": "shutdown"})));
    sent.take(&change(4, json!({"text": ""})));
    assert_eq!(sent.open["/w/a.ryo"].1, 4);
    sent.take(b"no header\r\n\r\n");
    assert!(sent.over);
}
