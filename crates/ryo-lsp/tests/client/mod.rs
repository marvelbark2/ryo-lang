//! An editor for the tests: it drives a server through two pipes, and believes
//! nothing that it says.
//!
//! What the server writes is taken apart here by code that has nothing in common
//! with the server's: each frame has to have one `Content-Length` and nothing
//! else before a body that is one object of JSON, with `jsonrpc` and the members
//! of a request, a notification or an answer. Everything that came is kept.
//! Requests of the server are answered at once, with `null`.
//!
//! No test sleeps. [`Client::until`] reads on until something is so, and gives
//! up after a while with all that came.

// Each test is a program of its own, and none needs all of this.
#![allow(dead_code)]

use ryo_driver::command::{Console, Exit};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, PipeReader, PipeWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How long to wait for something that has to come.
pub const PATIENCE: Duration = Duration::from_secs(20);

/// What the server has published of a file.
#[derive(Debug, Clone, PartialEq)]
pub struct Published {
    pub version: Option<i64>,
    pub list: Vec<Value>,
}

/// A message, and when it was there.
#[derive(Debug, Clone)]
pub struct Received {
    pub message: Value,
    pub at: Instant,
}

/// How a server has ended.
#[derive(Debug)]
pub struct Ended {
    /// What `serve` gave.
    pub exit: io::Result<Exit>,
    /// What it wrote to the errors.
    pub err: String,
}

/// An editor with its server.
#[derive(Debug)]
pub struct Client {
    input: Option<PipeWriter>,
    output: Receiver<Result<Received, String>>,
    server: Option<JoinHandle<Ended>>,
    /// Everything that came, in its order.
    pub all: Vec<Received>,
    /// What is published, by URI. Lists that are empty are here too.
    pub published: BTreeMap<String, Published>,
    /// Whether the server has closed its output.
    pub over: bool,
    /// Whether to answer the requests of the server.
    pub polite: bool,
    /// How long [`Client::until`] waits.
    pub patience: Duration,
    next: i64,
}

impl Client {
    /// Starts a server that is this function.
    pub fn with(
        serve: impl FnOnce(PipeReader, &mut Console<'_>) -> io::Result<Exit> + Send + 'static,
    ) -> Client {
        let (reads, input) = io::pipe().expect("a pipe");
        let (output, mut writes) = io::pipe().expect("a pipe");
        let server = thread::spawn(move || {
            let mut err = Vec::new();
            let mut console = Console {
                out: &mut writes,
                err: &mut err,
                color: false,
            };
            let exit = serve(reads, &mut console);
            let err = String::from_utf8(err).expect("text");
            Ended { exit, err }
        });
        let (sender, receiver) = channel();
        thread::spawn(move || {
            let mut output = BufReader::new(output);
            while let Some(read) = frame(&mut output).transpose() {
                let at = Instant::now();
                let wrong = read.is_err();
                let read = read.map(|message| Received { message, at });
                if sender.send(read).is_err() || wrong {
                    return;
                }
            }
        });
        Client {
            input: Some(input),
            output: receiver,
            server: Some(server),
            all: Vec::new(),
            published: BTreeMap::new(),
            over: false,
            polite: true,
            patience: PATIENCE,
            next: 1000,
        }
    }

    /// Writes bytes as they are. The server may be gone, and that is no fault of
    /// the test.
    pub fn bytes(&mut self, bytes: &[u8]) {
        if let Some(input) = &mut self.input {
            let _ = input.write_all(bytes);
        }
    }

    /// Sends a message.
    pub fn send(&mut self, message: &Value) {
        self.bytes(&framed(message));
    }

    /// Sends a notification.
    pub fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// Sends a request, and gives its id.
    pub fn ask(&mut self, method: &str, params: Value) -> i64 {
        self.next += 1;
        let id = self.next;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    /// Takes the next message in, if one comes before this time.
    pub fn step(&mut self, until: Instant) -> bool {
        let left = until.saturating_duration_since(Instant::now());
        let received = match self.output.recv_timeout(left) {
            Ok(received) => received.expect("a right frame"),
            Err(RecvTimeoutError::Timeout) => return false,
            Err(RecvTimeoutError::Disconnected) => {
                self.over = true;
                return false;
            }
        };
        let message = &received.message;
        if message["method"] == "textDocument/publishDiagnostics" {
            let params = &message["params"];
            let uri = params["uri"].as_str().expect("a URI").to_owned();
            let version = params.get("version");
            let version = version.map(|one| one.as_i64().expect("a version"));
            let list = params["diagnostics"].as_array().expect("a list").clone();
            self.published.insert(uri, Published { version, list });
        }
        let id = message
            .get("id")
            .filter(|_| message.get("method").is_some());
        let answer = id.map(|id| json!({"jsonrpc": "2.0", "id": id, "result": null}));
        self.all.push(received);
        if let Some(answer) = answer.filter(|_| self.polite) {
            self.send(&answer);
        }
        true
    }

    /// Takes in what is there already.
    pub fn catch_up(&mut self) {
        while self.step(Instant::now()) {}
    }

    /// Reads on until this gives something. The error is what came until then.
    pub fn wait<T>(
        &mut self,
        patience: Duration,
        mut found: impl FnMut(&Client) -> Option<T>,
    ) -> Result<T, String> {
        let until = Instant::now() + patience;
        loop {
            if let Some(found) = found(self) {
                return Ok(found);
            }
            // The end of the server can be what somebody waits for.
            let over = self.over;
            if !self.step(until) && over == self.over {
                let why = if self.over {
                    "the server has ended"
                } else {
                    "nothing more came"
                };
                return Err(format!("{why}. This is what did:\n{}", self.transcript()));
            }
        }
    }

    /// Reads on until this gives something, and fails if it does not.
    #[track_caller]
    pub fn until<T>(&mut self, what: &str, found: impl FnMut(&Client) -> Option<T>) -> T {
        match self.wait(self.patience, found) {
            Ok(found) => found,
            Err(why) => panic!("{what}: {why}"),
        }
    }

    /// Everything that came, a line for each, cut if it is long.
    pub fn transcript(&self) -> String {
        let line = |one: &Received| {
            let text = one.message.to_string();
            let end = text.floor_char_boundary(1000);
            format!("  {}\n", &text[..end])
        };
        self.all.iter().map(line).collect()
    }

    /// The answer to a request: its result, or the code of its error.
    #[track_caller]
    pub fn answer(&mut self, id: impl Into<Value>) -> Result<Value, i64> {
        let id = id.into();
        let what = format!("an answer to {id}");
        self.until(&what, |client| {
            let is_it = |one: &&Received| is_answer(&one.message) && one.message["id"] == id;
            let message = &client.all.iter().find(is_it)?.message;
            Some(match message.get("error") {
                Some(error) => Err(error["code"].as_i64().expect("a code")),
                None => Ok(message["result"].clone()),
            })
        })
    }

    /// Asks, and waits for the answer.
    #[track_caller]
    pub fn get(&mut self, method: &str, params: Value) -> Result<Value, i64> {
        let id = self.ask(method, params);
        self.answer(id)
    }

    /// Sends `initialize` and `initialized`, and gives the result of the first.
    #[track_caller]
    pub fn initialize(&mut self, params: Value) -> Value {
        let result = self.get("initialize", params).expect("a result");
        self.notify("initialized", json!({}));
        result
    }

    pub fn open(&mut self, uri: &str, version: i64, text: &str) {
        let document = json!({"uri": uri, "languageId": "ryo", "version": version, "text": text});
        self.notify("textDocument/didOpen", json!({"textDocument": document}));
    }

    pub fn change(&mut self, uri: &str, version: i64, text: &str) {
        let document = json!({"uri": uri, "version": version});
        let params = json!({"textDocument": document, "contentChanges": [{"text": text}]});
        self.notify("textDocument/didChange", params);
    }

    pub fn save(&mut self, uri: &str) {
        self.notify(
            "textDocument/didSave",
            json!({"textDocument": {"uri": uri}}),
        );
    }

    pub fn close(&mut self, uri: &str) {
        self.notify(
            "textDocument/didClose",
            json!({"textDocument": {"uri": uri}}),
        );
    }

    /// Says that the client has seen something happen to these files.
    pub fn watched(&mut self, uris: &[&str]) {
        let changes: Vec<Value> = uris
            .iter()
            .map(|uri| json!({"uri": uri, "type": 2}))
            .collect();
        self.notify(
            "workspace/didChangeWatchedFiles",
            json!({"changes": changes}),
        );
    }

    /// How many messages with a method have come.
    pub fn count(&self, method: &str) -> usize {
        let is_it = |one: &&Received| one.message["method"] == method;
        self.all.iter().filter(is_it).count()
    }

    /// Every list that was published of a URI, in the order they came.
    pub fn lists(&self, uri: &str) -> Vec<Published> {
        let of = |one: &Received| {
            let params = &one.message["params"];
            let is_it =
                one.message["method"] == "textDocument/publishDiagnostics" && params["uri"] == uri;
            is_it.then(|| Published {
                version: params["version"].as_i64(),
                list: params["diagnostics"].as_array().expect("a list").clone(),
            })
        };
        self.all.iter().filter_map(of).collect()
    }

    /// What is published and not empty: by URI, each diagnostic by its code and
    /// range.
    pub fn problems(&self) -> BTreeMap<String, Vec<String>> {
        let some = self
            .published
            .iter()
            .filter(|(_, one)| !one.list.is_empty());
        some.map(|(uri, one)| (uri.clone(), one.list.iter().map(entry).collect()))
            .collect()
    }

    /// Closes the input, reads what is still to come, and says how the server
    /// ended.
    #[track_caller]
    pub fn end(&mut self) -> Ended {
        self.input = None;
        self.until("the server ends", |client| client.over.then_some(()));
        let server = self.server.take().expect("it ends once");
        server.join().expect("the server does not panic")
    }

    /// Shuts the server down, which has to end as it should.
    #[track_caller]
    pub fn shut_down(&mut self) {
        assert_eq!(self.get("shutdown", Value::Null), Ok(Value::Null));
        self.notify("exit", Value::Null);
        let ended = self.end();
        assert_eq!(ended.exit.expect("nothing fails"), Exit::Good);
        assert_eq!(ended.err, "");
    }
}

/// Whether a message is an answer.
pub fn is_answer(message: &Value) -> bool {
    message.get("method").is_none()
}

/// A diagnostic as sessions write it: its code and its range.
pub fn entry(diagnostic: &Value) -> String {
    let at = |end: &str| {
        let position = &diagnostic["range"][end];
        format!("{}:{}", position["line"], position["character"])
    };
    let code = diagnostic["code"].as_str().expect("a code");
    format!("{code} {}-{}", at("start"), at("end"))
}

/// A message with its header.
pub fn framed(message: &Value) -> Vec<u8> {
    let body = message.to_string();
    format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

/// Reads a frame, and says what is wrong in it. `None` at the end.
fn frame(output: &mut impl BufRead) -> Result<Option<Value>, String> {
    let failed = |error: io::Error| error.to_string();
    let mut line = String::new();
    if output.read_line(&mut line).map_err(failed)? == 0 {
        return Ok(None);
    }
    let length = line.strip_prefix("Content-Length: ");
    let length = length.and_then(|rest| rest.strip_suffix("\r\n"));
    let length = length.and_then(|digits| digits.parse::<usize>().ok());
    let length = length.ok_or_else(|| format!("no length: {line:?}"))?;
    line.clear();
    output.read_line(&mut line).map_err(failed)?;
    if line != "\r\n" {
        return Err(format!("more than a length: {line:?}"));
    }
    let mut body = vec![0; length];
    output.read_exact(&mut body).map_err(failed)?;
    let body = String::from_utf8(body).map_err(|error| error.to_string())?;
    let message: Value = serde_json::from_str(&body).map_err(|error| error.to_string())?;
    let has = |name: &str| message.get(name).is_some();
    let right = message["jsonrpc"] == "2.0"
        && match (message["method"].is_string(), has("id")) {
            // An answer has a result or an error, and never both.
            (false, true) => !has("method") && has("result") != has("error"),
            (true, _) => !has("result") && !has("error"),
            (false, false) => false,
        };
    match right {
        true => Ok(Some(message)),
        false => Err(format!("no message: {body}")),
    }
}

/// The URI of a path, as the server makes it of the path of a file.
pub fn uri(path: &Path) -> String {
    let path = path.to_str().expect("a path in UTF-8");
    let encoded = |byte: u8| match byte {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
            char::from(byte).to_string()
        }
        byte => format!("%{byte:02X}"),
    };
    let path: String = path.bytes().map(encoded).collect();
    format!("file://{path}")
}

/// A directory with files, which goes away with it.
#[derive(Debug)]
pub struct Files(tempfile::TempDir);

impl Files {
    pub fn new(files: &[(&str, &str)]) -> Files {
        let directory = Files(tempfile::tempdir().expect("a temporary directory"));
        for (name, text) in files {
            directory.write(name, text);
        }
        directory
    }

    pub fn path(&self, name: &str) -> PathBuf {
        match name {
            "" => self.0.path().to_owned(),
            name => self.0.path().join(name),
        }
    }

    pub fn uri(&self, name: &str) -> String {
        uri(&self.path(name))
    }

    pub fn write(&self, name: &str, text: &str) {
        let path = self.path(name);
        std::fs::create_dir_all(path.parent().expect("a directory")).expect("a directory");
        std::fs::write(path, text).expect("a file");
    }

    pub fn remove(&self, name: &str) {
        std::fs::remove_file(self.path(name)).expect("there is a file");
    }
}
