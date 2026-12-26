//! The protocol: messages from the editor, answers to it, and what the server
//! says on its own. It is the Language Server Protocol 3.17.
//!
//! # Design note (T-LS-01)
//!
//! Three threads have a part in a server.
//!
//! - **One reads.** It takes the stream apart (`frame`) and reads what each
//!   message says (`message`), so that a large one keeps nobody waiting.
//! - **One checks**, one package after the other ([`crate::diagnostics`]).
//! - **The loop**, on the thread of the caller, has all the state: the
//!   documents and what is published. It alone writes. It never waits for a
//!   check, so an answer never does.
//!
//! The first two send to the loop through one channel, whose end of time is
//! also the clock that starts a check. It holds `WAITING` messages: an editor
//! that is faster than the server fills the pipe, not the memory.
//!
//! **Requests are answered in their order, each once.** Before the loop answers
//! one it looks at what waits behind it, for the request may have been cancelled
//! already. Nothing else overtakes anything: an answer is about the text that
//! the client had when it asked.
//!
//! **A mistake of the server costs one answer.** A panic in a request is
//! caught, and one in a check too. A write that fails ends the server, for
//! nobody is there any more.
//!
//! **At the end the loop returns**, and waits for nobody. The thread that reads
//! may be waiting for an input that never comes. Each of the two ends when it
//! wants to send something and there is no loop.
//!
//! ## To add a request
//!
//! Requests about the text of one document are here already, and a new one goes
//! the same way:
//!
//! 1. `message`: a variant of `Request` with what its params say, and a line in
//!    the function `request` with its method. If the client has to be able to do
//!    something for it, a field of `Client`.
//! 2. This module: the function `request` of the loop has a line for each
//!    variant. What it gives is JSON.
//! 3. `CAPABILITIES`: what the server says that it can do.
//!
//! The requests about the program (T-LS-02: `semantic` and `actions`) will be
//! answered from the last [`Checked`](ryo_driver::check::Checked) of the package.
//! There is nothing for that yet: a check ends as plain values now, and its
//! program stays on the thread that made it.
//!
//! ## Rejected
//!
//! - *A runtime for asynchronous code*, or a thread for each request. There is
//!   one text, and all that the server does for a request takes milliseconds.
//! - *Changes as pieces of a text.* They are counted in lines, and an editor
//!   ends a line at a lone CR where §2.1(2) does not. A client and a server that
//!   disagree about one line spoil a text without either noticing, so a text
//!   comes whole each time.
//! - *The crates `lsp-server` and `lsp-types`*: see `frame`. The second takes a
//!   whole message for wrong if one URI in it is not strictly written.

pub(crate) mod documents;
mod folding;
mod formatting;
mod frame;
pub(crate) mod message;
pub(crate) mod position;
#[cfg(test)]
mod sample;
mod symbols;
#[cfg(test)]
mod tests;
pub(crate) mod uri;

use self::documents::{Document, Documents};
use self::frame::Frame;
use self::message::{Client, Grade, Id, Message, Notification, Request, code};
use self::position::Lines;
use crate::diagnostics::Diagnostics;
use crate::diagnostics::check::{self, Check, Job, Outcome};
use ryo_base::render::visible;
use ryo_base::{Encoding, SourceDb};
use ryo_driver::command::{Console, Exit};
use ryo_syntax::parse::decl;
use ryo_syntax::tree::SyntaxNode;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::io::{self, BufReader, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::thread;
use std::time::Instant;

/// How many messages wait for the loop at most, and how many it looks at
/// before it answers a request.
const WAITING: usize = 16;

/// What the server can do, but for the encoding of positions, which the client
/// has a say in.
const CAPABILITIES: &str = concat!(
    r#""textDocumentSync":{"openClose":true,"change":1,"save":true},"#,
    r#""documentSymbolProvider":true,"#,
    r#""foldingRangeProvider":true,"#,
    r#""documentFormattingProvider":true"#,
);

/// What `client/registerCapability` asks for: that the client watches the files
/// that make a package, the one that says what its dependencies have to be, and
/// the directory in which `ryo deps` puts them. The directories that a path leads
/// to are asked for as they become known ([`crate::diagnostics`]).
const WATCH: &str = concat!(
    r#"{"registrations":[{"id":"ryo-files","method":"workspace/didChangeWatchedFiles","#,
    r#""registerOptions":{"watchers":[{"globPattern":"**/ryo.toml"},"#,
    r#"{"globPattern":"**/ryo.lock"},{"globPattern":"**/.ryo/deps/*"},"#,
    r#"{"globPattern":"**/*.ryo"}]}}]}"#,
);

/// Something that the loop has to do.
#[derive(Debug)]
enum Event {
    Message(Message),
    /// The input has ended where a message could begin.
    End,
    /// The input makes no sense any more, and why.
    Broken(Cow<'static, str>),
    /// A check has ended.
    Checked(Outcome),
}

/// See [`crate::serve`]. `check` is what a package is checked with.
pub(crate) fn serve(
    input: impl Read + Send + 'static,
    console: &mut Console<'_>,
    check: Check,
) -> io::Result<Exit> {
    let (events, inbox) = sync_channel(WAITING);
    let (jobs, orders) = channel();
    let reader = events.clone();
    let named = |name: &str| thread::Builder::new().name(name.to_owned());
    named("ryo-lsp-read").spawn(move || listen(input, &reader))?;
    named("ryo-lsp-check")
        .stack_size(check::STACK)
        .spawn(move || work(&orders, &events, check))?;
    let server = Server {
        console,
        jobs,
        waiting: VecDeque::new(),
        documents: Documents::default(),
        phase: Phase::New,
    };
    server.run(&inbox)
}

/// The thread that reads: sends all that comes, until it ends or the loop has.
fn listen(input: impl Read, events: &SyncSender<Event>) {
    let mut input = BufReader::with_capacity(64 << 10, input);
    loop {
        let next = catch_unwind(AssertUnwindSafe(|| match frame::read(&mut input) {
            Frame::Body(body) => Event::Message(message::read(&body)),
            Frame::TooLong => {
                let why = format!("a message has at most {} MiB", frame::BODY >> 20);
                Event::Message(Message::Fault(None, code::INVALID, why))
            }
            Frame::End => Event::End,
            Frame::Broken(why) => Event::Broken(why),
        }));
        // The loop would wait for ever if nothing came from here any more.
        let next = next.unwrap_or(Event::Broken("the server cannot read its input".into()));
        let last = matches!(next, Event::End | Event::Broken(_));
        if events.send(next).is_err() || last {
            return;
        }
    }
}

/// The thread that checks: does what it is told to, until nobody is there to
/// tell it or to listen.
fn work(orders: &Receiver<(Job, Encoding)>, events: &SyncSender<Event>, mut check: Check) {
    while let Ok((job, encoding)) = orders.recv() {
        let outcome = check::run(job, encoding, &mut check);
        if events.send(Event::Checked(outcome)).is_err() {
            return;
        }
    }
}

/// How far the client is.
enum Phase {
    /// It has not said who it is.
    New,
    Running {
        client: Client,
        diagnostics: Box<Diagnostics>,
        /// Whether it was asked to watch files, if it can.
        watched: bool,
    },
    /// It wants nothing more but to leave.
    ShutDown,
}

/// The loop and what it knows.
struct Server<'a, 'c> {
    console: &'a mut Console<'c>,
    /// To the thread that checks.
    jobs: Sender<(Job, Encoding)>,
    /// What was looked at and comes next, in its order.
    waiting: VecDeque<Event>,
    documents: Documents,
    phase: Phase,
}

/// The result of a request as JSON, or the code of the error and what it means
/// here.
type Answer = Result<String, (i32, String)>;

fn refused(code: i32, why: &str) -> Answer {
    Err((code, why.to_owned()))
}

impl Server<'_, '_> {
    fn run(mut self, inbox: &Receiver<Event>) -> io::Result<Exit> {
        loop {
            // First, so that a stream of messages cannot put a check off.
            let due = self.start_check();
            let next = match (self.waiting.pop_front(), due) {
                (Some(event), _) => Ok(event),
                (None, None) => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
                (None, Some(due)) => {
                    inbox.recv_timeout(due.saturating_duration_since(Instant::now()))
                }
            };
            match next {
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return self.break_off(GONE),
                Ok(Event::Broken(why)) => return self.break_off(&why),
                Ok(Event::End) => return Ok(self.leave()),
                Ok(Event::Checked(outcome)) => {
                    if let Phase::Running { diagnostics, .. } = &mut self.phase {
                        let now = Instant::now();
                        let messages = diagnostics.finish(outcome, &self.documents, now);
                        self.send_all(&messages)?;
                    }
                }
                Ok(Event::Message(message)) => {
                    if let Some(exit) = self.message(message, inbox)? {
                        return Ok(exit);
                    }
                }
            }
        }
    }

    /// Starts the check that is due, if one is. Says when the next will be.
    fn start_check(&mut self) -> Option<Instant> {
        let Phase::Running {
            client,
            diagnostics,
            ..
        } = &mut self.phase
        else {
            return None;
        };
        if let Some(job) = diagnostics.start(&self.documents, Instant::now()) {
            // That thread ends after the loop does, so it is there.
            let _ = self.jobs.send((job, client.encoding));
        }
        diagnostics.due()
    }

    fn send(&mut self, message: &str) -> io::Result<()> {
        frame::write(self.console.out, message)
    }

    fn send_all(&mut self, messages: &[String]) -> io::Result<()> {
        messages.iter().try_for_each(|message| self.send(message))
    }

    /// How the server ends if the client leaves now.
    fn leave(&self) -> Exit {
        match self.phase {
            Phase::ShutDown => Exit::Good,
            Phase::New | Phase::Running { .. } => Exit::Refused,
        }
    }

    /// Ends the server because there is no next message to be found.
    fn break_off(&mut self, why: &str) -> io::Result<Exit> {
        writeln!(self.console.err, "ryo lsp: {}", visible(why))?;
        Ok(Exit::Failed)
    }

    /// Does what a message wants. Says how the server ends, if it does.
    fn message(&mut self, message: Message, inbox: &Receiver<Event>) -> io::Result<Option<Exit>> {
        match message {
            Message::Response(id) => {
                if let (Some(Id::Text(id)), Phase::Running { diagnostics, .. }) =
                    (id, &mut self.phase)
                {
                    diagnostics.answered(&id, Instant::now());
                }
            }
            Message::Fault(id, code, why) => {
                self.send(&message::refusal(id.as_ref(), code, &why))?;
            }
            Message::Notification(Notification::Exit) => return Ok(Some(self.leave())),
            Message::Notification(notification) => {
                let messages = self.notification(notification);
                self.send_all(&messages)?;
            }
            Message::Request(id, request) => {
                while self.waiting.len() < WAITING
                    && let Ok(event) = inbox.try_recv()
                {
                    self.waiting.push_back(event);
                }
                let answer = match self.is_cancelled(&id) {
                    true => refused(code::CANCELLED, "this request was cancelled"),
                    false => self.request(request)?,
                };
                self.send(&match answer {
                    Ok(result) => message::answer(&id, &result),
                    Err((code, why)) => message::refusal(Some(&id), code, &why),
                })?;
            }
        }
        Ok(None)
    }

    /// Whether the request `id`, which is next, has its `$/cancelRequest` among
    /// what waits. As any notification, that counts only while the server runs.
    fn is_cancelled(&self, id: &Id) -> bool {
        let is_cancel = |event: &Event| match event {
            Event::Message(Message::Notification(Notification::Cancel(one))) => one == id,
            _ => false,
        };
        matches!(self.phase, Phase::Running { .. }) && self.waiting.iter().any(is_cancel)
    }

    fn request(&mut self, request: Request) -> io::Result<Answer> {
        Ok(match (&self.phase, request) {
            (Phase::New, Request::Initialize(Ok(client))) => Ok(self.initialize(client)),
            (Phase::New, Request::Initialize(Err(why))) => Err((code::UNFIT, why)),
            (Phase::New, _) => refused(code::TOO_EARLY, "`initialize` comes first"),
            (Phase::ShutDown, _) => refused(code::INVALID, "nothing is answered after `shutdown`"),
            (Phase::Running { client, .. }, request) => match request {
                Request::Initialize(_) => refused(code::INVALID, "`initialize` comes only once"),
                Request::Shutdown => {
                    self.phase = Phase::ShutDown;
                    Ok("null".to_owned())
                }
                Request::Symbols(uri) => return self.about(&uri, &client.clone(), symbols_of),
                Request::Folds(uri) => return self.about(&uri, &client.clone(), folds_of),
                Request::Layout(uri) => return self.about(&uri, &client.clone(), layout_of),
                Request::Unfit(why) => Err((code::UNFIT, why)),
                Request::Unknown(method) => {
                    let why = format!("this server does not know `{method}`");
                    Err((code::UNKNOWN, why))
                }
            },
        })
    }

    fn initialize(&mut self, client: Client) -> String {
        let encoding = match client.encoding {
            Encoding::Utf8 => "utf-8",
            Encoding::Utf16 | Encoding::Utf32 => "utf-16",
        };
        self.phase = Phase::Running {
            diagnostics: Box::new(Diagnostics::new(&client)),
            client,
            watched: false,
        };
        let version = env!("CARGO_PKG_VERSION");
        format!(
            r#"{{"capabilities":{{"positionEncoding":"{encoding}",{CAPABILITIES}}},"serverInfo":{{"name":"ryo","version":"{version}"}}}}"#
        )
    }

    /// Answers a request about the text of a source. It is `null` if that is not
    /// open or is no source (an interim reading, both), or if there is no
    /// answer. The `Err` of `answer` is a mistake of the server that somebody
    /// should hear of.
    fn about(
        &mut self,
        uri: &str,
        client: &Client,
        answer: fn(&Document, &Client) -> Result<Option<String>, String>,
    ) -> io::Result<Answer> {
        let null = || Ok("null".to_owned());
        let Some(document) = self.documents.source(uri) else {
            return Ok(null());
        };
        // Nothing is changed in there that could be left half done.
        let answer = catch_unwind(AssertUnwindSafe(|| answer(document, client)));
        Ok(match answer {
            Ok(Ok(Some(answer))) => Ok(answer),
            Ok(Ok(None)) => null(),
            Ok(Err(why)) => {
                self.send(&message::log(Grade::Error, &why))?;
                null()
            }
            Err(_) => refused(code::INTERNAL, "the server has made a mistake"),
        })
    }

    /// Takes note of something. Gives the messages that follow from it.
    fn notification(&mut self, notification: Notification) -> Vec<String> {
        let Phase::Running {
            client,
            diagnostics,
            watched,
        } = &mut self.phase
        else {
            return Vec::new();
        };
        let now = Instant::now();
        let documents = &mut self.documents;
        let saved = matches!(
            notification,
            Notification::Save(_) | Notification::Watched(_)
        );
        let touched: Vec<String> = match notification {
            Notification::Exit | Notification::Cancel(_) | Notification::Unknown => Vec::new(),
            Notification::Unfit(why) => return vec![message::log(Grade::Warning, &why)],
            Notification::Initialized => {
                let mut messages = Vec::new();
                if client.watches && !*watched {
                    *watched = true;
                    let method = "client/registerCapability";
                    messages.push(message::demand("ryo-watch", method, WATCH));
                }
                messages.extend(diagnostics.keep_folders(documents, now));
                return messages;
            }
            Notification::Open { uri, version, text } => {
                documents.open(uri, version, text).into_iter().collect()
            }
            Notification::Change { uri, version, text } => {
                documents.change(&uri, version, text).into_iter().collect()
            }
            Notification::Close(uri) => documents.close(&uri).into_iter().collect(),
            Notification::Save(uri) => uri::path(&uri).into_iter().collect(),
            Notification::Watched(uris) => uris.iter().filter_map(|one| uri::path(one)).collect(),
        };
        if touched.is_empty() {
            return Vec::new();
        }
        diagnostics.touch(&touched, saved, documents, now)
    }
}

/// Why there is nothing to wait for.
const GONE: &str = "the server has lost its input";

/// The answer to `textDocument/documentSymbol`.
fn symbols_of(document: &Document, client: &Client) -> Result<Option<String>, String> {
    Ok(parsed(document, client, |root, lines| {
        let all = symbols::symbols(root);
        match client.children {
            true => symbols::nested(&all, lines),
            false => symbols::flat(&all, &document.uri, lines),
        }
    }))
}

/// The answer to `textDocument/foldingRange`.
fn folds_of(document: &Document, client: &Client) -> Result<Option<String>, String> {
    Ok(parsed(document, client, folding::answer))
}

/// The answer to `textDocument/formatting`.
fn layout_of(document: &Document, client: &Client) -> Result<Option<String>, String> {
    let answer = formatting::answer(&document.text, client.encoding);
    answer.map_err(|why| format!("the formatter has made a mistake: {why}"))
}

/// Parses a document, and gives what `answer` makes of its tree and its lines.
/// `None` if it is longer than any source.
fn parsed(
    document: &Document,
    client: &Client,
    answer: impl FnOnce(&SyntaxNode, &Lines<'_>) -> String,
) -> Option<String> {
    let mut sources = SourceDb::new();
    let file = sources.add("buffer.ryo", &*document.text).ok()?;
    let file = sources.file(file);
    let parse = decl::parse(file.text(), file.id());
    let root = SyntaxNode::new_root(parse.tree);
    Some(answer(&root, &Lines::new(file, true, client.encoding)))
}
