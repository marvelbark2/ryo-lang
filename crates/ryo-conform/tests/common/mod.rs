//! A test double of the driver: enough of an implementation to run the
//! sample cases of `tests/cases/` and the cases the tests write.
//!
//! The check is real as far as `ryo-base` goes: every `.ryo` file is loaded
//! with `SourceDb::load`, so invalid UTF-8 yields the real `SRC0001`
//! diagnostic of rule R-2.1-1. Everything else is a hand-written model of
//! the sample programs: `slug_of`, `required_slug` and `slug_by_hand` as
//! functions, and a small notes application (routes `POST /notes`,
//! `GET /notes/{id}`, `POST /pay`, `POST /digest`, a socket at `/chat` and
//! a stream at `/ticks`). Its rules for anything outside the samples are
//! its own; it is not a model of the language.
//!
//! Knobs make it misbehave in the ways the runner must notice.

#![allow(dead_code)] // Each test binary uses part of the double.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ryo_base::SourceDb;
use ryo_conform::case::{
    Call, CallOutcome, CheckOptions, CheckReport, ConnId, ConnKind, Driver, DriverError,
    HttpRequest, HttpResponse, Input, Instance, Instant, JournalEntry, Mail, Mode, ModeSet, Need,
    Occurrence, Opened, OutboundReply, OutboundRequest, OutboundService, Output, Program, Row,
    Setup, StartError, TestOutcome, TestResult, WsMessage,
};
use ryo_conform::report::RuleRegistry;

/// The real registry of the workspace.
pub fn registry() -> RuleRegistry {
    RuleRegistry::load(&workspace().join("spec/rules.json")).expect("spec/rules.json is readable")
}

/// The workspace root.
pub fn workspace() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The sample cases.
pub fn samples() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/cases")
}

/// Writes `files` (path relative to `dir`, contents) under `dir`.
pub fn write_files(dir: &Path, files: &[(&str, &[u8])]) {
    for (path, bytes) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().expect("a file has a parent"))
            .expect("create directories");
        std::fs::write(p, bytes).expect("write a file");
    }
}

/// The test double.
#[derive(Debug, Clone)]
pub struct FakeDriver {
    /// The modes it offers.
    pub offered: ModeSet,
    /// Whether it provides a database.
    pub database: bool,
    /// Results of named tests other than "passed".
    pub test_results: BTreeMap<String, TestResult>,
    /// Adds implementation-defined and framing header fields, different in
    /// every mode, which the runner must ignore.
    pub noise: bool,
    /// In this mode, responses carry an extra observable header field.
    pub quirk: Option<Mode>,
    /// In this mode, the last byte of every response body is changed.
    pub tamper: Option<Mode>,
    /// The check panics.
    pub panic_in_check: bool,
}

impl Default for FakeDriver {
    fn default() -> FakeDriver {
        FakeDriver {
            offered: ModeSet::ALL,
            database: true,
            test_results: BTreeMap::new(),
            noise: true,
            quirk: None,
            tamper: None,
            panic_in_check: false,
        }
    }
}

fn sources(program: &Program) -> impl Iterator<Item = (&String, &Vec<u8>)> {
    program.files().iter().filter(|(p, _)| p.ends_with(".ryo"))
}

fn texts(program: &Program) -> Vec<String> {
    sources(program)
        .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
        .collect()
}

/// `s.slug()` as the sample needs it: lower-cased ASCII letters and digits
/// stay, anything else collapses into single `-` separators, trimmed at
/// both ends.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            if gap && !out.is_empty() {
                out.push('-');
            }
            gap = false;
            out.push(c.to_ascii_lowercase());
        } else {
            gap = true;
        }
    }
    out
}

/// An instant as PostgreSQL writes a `timestamptz` with the time zone UTC.
fn pg_time(i: Instant) -> String {
    let s = i.to_string();
    let date_time = s[..19].replace('T', " ");
    let frac = s[20..26].trim_end_matches('0');
    if frac.is_empty() {
        format!("{date_time}+00")
    } else {
        format!("{date_time}.{frac}+00")
    }
}

fn json_str(s: &str) -> String {
    serde_json::to_string(s).expect("a string encodes")
}

impl Driver for FakeDriver {
    fn modes(&self) -> ModeSet {
        self.offered
    }

    fn provides(&self, need: Need) -> bool {
        match need {
            Need::Database => self.database,
            _ => false,
        }
    }

    fn check(
        &self,
        program: &Program,
        _options: &CheckOptions,
    ) -> Result<CheckReport, DriverError> {
        assert!(!self.panic_in_check, "the fake check was told to panic");
        let mut db = SourceDb::new();
        let mut report = CheckReport::default();
        for (path, bytes) in sources(program) {
            let loaded = db
                .load(path.clone(), bytes.clone())
                .map_err(|e| DriverError::failed(e.to_string()))?;
            report.diagnostics.extend(loaded.diagnostics);
        }
        if report.diagnostics.iter().all(|d| !d.is_error()) {
            // The fake's surface: the names of `pub fn` declarations, one per
            // line, sorted.
            let mut names: Vec<String> = texts(program)
                .iter()
                .flat_map(|t| {
                    t.lines()
                        .filter_map(|l| l.strip_prefix("pub fn "))
                        .map(|r| r.split('(').next().unwrap_or("").to_owned())
                        .collect::<Vec<_>>()
                })
                .collect();
            names.sort();
            let mut surface = String::new();
            for n in names {
                surface.push_str(&n);
                surface.push('\n');
            }
            report.surface = Some(surface.into_bytes());
        }
        Ok(report)
    }

    fn run_tests(
        &self,
        program: &Program,
        _mode: Mode,
        setup: &Setup,
    ) -> Result<Vec<TestOutcome>, StartError> {
        startup(program, setup)?;
        let mut out = Vec::new();
        for text in texts(program) {
            for line in text.lines() {
                if let Some(rest) = line.trim_start().strip_prefix("test \"")
                    && let Some(name) = rest.split('"').next()
                {
                    out.push(TestOutcome {
                        name: name.to_owned(),
                        result: self
                            .test_results
                            .get(name)
                            .cloned()
                            .unwrap_or(TestResult::Passed),
                    });
                }
            }
        }
        Ok(out)
    }

    fn start<'d>(
        &'d self,
        program: &Program,
        mode: Mode,
        setup: &Setup,
        outbound: Arc<dyn OutboundService>,
    ) -> Result<Box<dyn Instance + 'd>, StartError> {
        startup(program, setup)?;
        Ok(Box::new(FakeInstance {
            driver: self,
            mode,
            clock: setup.clock,
            seed: setup.seed,
            outbound,
            seq: 0,
            journal: Vec::new(),
            notes: Vec::new(),
            next_id: 0,
            sockets: Vec::new(),
            next_conn: 1,
            jobs: Vec::new(),
            refuse: 0,
        }))
    }
}

/// The fake's startup: every `env("NAME")` of the program must be set.
fn startup(program: &Program, setup: &Setup) -> Result<(), StartError> {
    for text in texts(program) {
        for part in text.split("env(\"").skip(1) {
            let name = part.split('"').next().unwrap_or("");
            if !setup.env.iter().any(|(n, _)| n == name) {
                return Err(StartError::Startup {
                    message: format!("the environment variable {name} is not set"),
                });
            }
        }
    }
    Ok(())
}

#[derive(Debug)]
struct Note {
    id: String,
    title: String,
    slug: String,
    created_at: Instant,
}

#[derive(Debug)]
struct Job {
    name: String,
    args: String,
    at: Instant,
    done: bool,
}

struct FakeInstance<'d> {
    driver: &'d FakeDriver,
    mode: Mode,
    clock: Instant,
    seed: u64,
    outbound: Arc<dyn OutboundService>,
    seq: u64,
    journal: Vec<JournalEntry>,
    notes: Vec<Note>,
    next_id: u64,
    sockets: Vec<ConnId>,
    next_conn: u32,
    jobs: Vec<Job>,
    refuse: u32,
}

impl FakeInstance<'_> {
    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    fn record(&mut self, occurrence: Occurrence) {
        let seq = self.next_seq();
        self.journal.push(JournalEntry { seq, occurrence });
    }

    /// A request id: derived from the seed and the position, never from the
    /// mode (obligation 3 of the driver contract).
    fn request_id(&self) -> String {
        format!("{:016x}", self.seed.rotate_left(17) ^ self.seq)
    }

    fn respond(&mut self, status: u16, media: &str, body: Vec<u8>) -> HttpResponse {
        let seq = self.next_seq();
        let mut headers = vec![("Content-Type".to_owned(), media.to_owned())];
        if self.driver.noise {
            headers.insert(0, ("Server".to_owned(), format!("fake/{}", self.mode)));
            headers.push(("Date".to_owned(), self.clock.to_string()));
            headers.push((
                "X-Ryo-Request-Id".to_owned(),
                format!("{}-{}", self.mode, self.seq),
            ));
            headers.push(("Content-Length".to_owned(), body.len().to_string()));
            headers.push(("Vary".to_owned(), "Accept-Encoding".to_owned()));
        }
        if self.driver.quirk == Some(self.mode) {
            headers.push(("X-Quirk".to_owned(), "1".to_owned()));
        }
        let mut body = body;
        if self.driver.tamper == Some(self.mode)
            && let Some(last) = body.last_mut()
        {
            *last ^= 0x01;
        }
        HttpResponse {
            seq,
            status,
            headers,
            body,
        }
    }

    fn problem(&mut self, status: u16, name: &str, title: &str, rest: &str) -> HttpResponse {
        let instance = format!("urn:ryo:request:{}", self.request_id());
        let body = format!(
            r#"{{"type":"urn:ryo:error:{name}","title":"{title}","status":{status},"instance":"{instance}"{rest}}}"#
        );
        self.respond(status, "application/problem+json", body.into_bytes())
    }

    fn note_json(n: &Note) -> String {
        format!(
            r#"{{"id":{},"title":{},"slug":{}}}"#,
            json_str(&n.id),
            json_str(&n.title),
            json_str(&n.slug)
        )
    }

    fn handle(&mut self, r: &HttpRequest) -> HttpResponse {
        let path = r.target.split('?').next().unwrap_or("");
        match (r.method.as_str(), path) {
            ("POST", "/notes") => {
                let title = serde_json::from_slice::<serde_json::Value>(&r.body)
                    .ok()
                    .and_then(|v| v.get("title").and_then(|t| t.as_str()).map(str::to_owned));
                let Some(title) = title.filter(|t| !t.is_empty() && t.chars().count() <= 120)
                else {
                    return self.problem(
                        422,
                        "invalid",
                        "invalid",
                        r#","errors":[{"field":"title","code":"length"}]"#,
                    );
                };
                // A refused commit runs the turn again (§19.3): nothing of
                // the refused attempt is observable.
                self.refuse = self.refuse.saturating_sub(1);
                self.next_id += 1;
                let note = Note {
                    id: format!(
                        "{:012x}",
                        (self.seed ^ self.next_id.wrapping_mul(0x9e37_79b9)) & 0xffff_ffff_ffff
                    ),
                    slug: slug(&title),
                    title,
                    created_at: self.clock,
                };
                let body = Self::note_json(&note).into_bytes();
                self.notes.push(note);
                self.record(Occurrence::Commit {
                    tables: vec!["note".to_owned()],
                });
                self.respond(201, "application/json", body)
            }
            ("GET", p) if p.starts_with("/notes/") => {
                let id = &p["/notes/".len()..];
                match self.notes.iter().find(|n| n.id == id) {
                    Some(n) => {
                        let body = Self::note_json(n).into_bytes();
                        self.respond(200, "application/json", body)
                    }
                    None => self.problem(404, "not_found", "not found", r#","what":"note""#),
                }
            }
            ("POST", "/pay") => {
                let request = OutboundRequest {
                    method: "POST".to_owned(),
                    url: "https://pay.test/charges".to_owned(),
                    headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
                    body: r.body.clone(),
                };
                self.record(Occurrence::Outbound(request.clone()));
                match self.outbound.respond(&request) {
                    OutboundReply::Response {
                        status: 200..=299, ..
                    } => self.respond(200, "application/json", br#"{"paid":true}"#.to_vec()),
                    OutboundReply::Response { status, .. } => self.problem(
                        502,
                        "upstream",
                        "upstream",
                        &format!(r#","service":"pay","upstream_status":{status}"#),
                    ),
                    OutboundReply::ConnectionFailed => {
                        self.problem(502, "upstream", "upstream", r#","service":"pay""#)
                    }
                    OutboundReply::TimedOut => self.problem(504, "timeout", "timeout", ""),
                }
            }
            ("POST", "/digest") => {
                let at = self.clock.offset_by(3_600_000_000).expect("in range");
                let args = format!(r#"{{"notes":{}}}"#, self.notes.len());
                self.jobs.push(Job {
                    name: "send_digest".to_owned(),
                    args: args.clone(),
                    at,
                    done: false,
                });
                self.record(Occurrence::Job {
                    name: "send_digest".to_owned(),
                    args,
                    at,
                });
                self.respond(202, "application/json", b"{}".to_vec())
            }
            _ => self.problem(404, "not_found", "not found", ""),
        }
    }
}

impl Instance for FakeInstance<'_> {
    fn call(&mut self, call: &Call) -> Result<CallOutcome, DriverError> {
        let text = match &call.input {
            Some(Input::Text(t)) => t.clone(),
            Some(Input::Bytes(b)) => String::from_utf8_lossy(b).into_owned(),
            None => String::new(),
        };
        Ok(match call.function.as_str() {
            "slug_of" | "slug_by_hand" => {
                CallOutcome::Returned(Output::Json(json_str(&slug(&text))))
            }
            "required_slug" => {
                let s = slug(&text);
                if s.is_empty() {
                    CallOutcome::Threw {
                        name: "BadRequest".to_owned(),
                        encoding: r#"{"type":"urn:ryo:error:bad_request","title":"bad request","status":400,"detail":"no letters or digits"}"#
                            .to_owned(),
                    }
                } else {
                    CallOutcome::Returned(Output::Json(json_str(&s)))
                }
            }
            "count_notes" => CallOutcome::Returned(Output::Json(self.notes.len().to_string())),
            "reset" => {
                if call.commit {
                    self.notes.clear();
                    self.record(Occurrence::Commit {
                        tables: vec!["note".to_owned()],
                    });
                }
                CallOutcome::Returned(Output::Nothing)
            }
            "explode" => CallOutcome::Faulted {
                name: "internal".to_owned(),
            },
            other => {
                return Err(DriverError::failed(format!(
                    "the fake knows no function `{other}`"
                )));
            }
        })
    }

    fn request(&mut self, request: &HttpRequest) -> Result<HttpResponse, DriverError> {
        Ok(self.handle(request))
    }

    fn request_all(&mut self, requests: &[HttpRequest]) -> Result<Vec<HttpResponse>, DriverError> {
        // Served last to first, to show that the runner does not depend on
        // the order of concurrent responses.
        let mut out: Vec<HttpResponse> = Vec::with_capacity(requests.len());
        for r in requests.iter().rev() {
            out.push(self.handle(r));
        }
        out.reverse();
        Ok(out)
    }

    fn open(&mut self, request: &HttpRequest, kind: ConnKind) -> Result<Opened, DriverError> {
        match (kind, request.target.as_str()) {
            (ConnKind::Socket, "/chat") => {
                let conn = ConnId(self.next_conn);
                self.next_conn += 1;
                self.sockets.push(conn);
                let seq = self.next_seq();
                Ok(Opened::Connected {
                    conn,
                    seq,
                    status: 101,
                    headers: vec![("Upgrade".to_owned(), "websocket".to_owned())],
                })
            }
            (ConnKind::Stream, "/ticks") => {
                let conn = ConnId(self.next_conn);
                self.next_conn += 1;
                let seq = self.next_seq();
                for i in 1..=2 {
                    self.record(Occurrence::Chunk {
                        conn,
                        bytes: format!("data: {i}\n\n").into_bytes(),
                    });
                }
                self.record(Occurrence::Ended { conn });
                Ok(Opened::Connected {
                    conn,
                    seq,
                    status: 200,
                    headers: vec![("Content-Type".to_owned(), "text/event-stream".to_owned())],
                })
            }
            _ => Ok(Opened::Answered(self.handle(request))),
        }
    }

    fn send(&mut self, conn: ConnId, message: &WsMessage) -> Result<(), DriverError> {
        if !self.sockets.contains(&conn) {
            return Err(DriverError::failed("send on a closed socket"));
        }
        match message {
            WsMessage::Text(t) if t == "bye" => {
                self.sockets.retain(|c| *c != conn);
                self.record(Occurrence::Closed {
                    conn,
                    code: 1000,
                    reason: String::new(),
                });
            }
            WsMessage::Text(t) => {
                for c in self.sockets.clone() {
                    self.record(Occurrence::Message {
                        conn: c,
                        message: WsMessage::Text(t.clone()),
                    });
                }
            }
            WsMessage::Binary(_) => {}
        }
        Ok(())
    }

    fn close(&mut self, conn: ConnId, _code: u16, _reason: &str) -> Result<(), DriverError> {
        self.sockets.retain(|c| *c != conn);
        Ok(())
    }

    fn advance(&mut self, by: Duration) -> Result<(), DriverError> {
        let micros = i64::try_from(by.as_micros()).map_err(|_| DriverError::failed("too far"))?;
        self.clock = self
            .clock
            .offset_by(micros)
            .ok_or_else(|| DriverError::failed("too far"))?;
        Ok(())
    }

    fn run_jobs(&mut self) -> Result<(), DriverError> {
        let due: Vec<usize> = (0..self.jobs.len())
            .filter(|&i| !self.jobs[i].done && self.jobs[i].at <= self.clock)
            .collect();
        for i in due {
            self.jobs[i].done = true;
            let body = format!("{} notes", self.notes.len());
            self.record(Occurrence::Mail(Mail {
                from: None,
                to: "team@case.test".to_owned(),
                cc: Vec::new(),
                bcc: Vec::new(),
                reply_to: None,
                subject: "Digest".to_owned(),
                body,
                html: false,
            }));
        }
        Ok(())
    }

    fn refuse_commits(&mut self, count: u32) -> Result<(), DriverError> {
        self.refuse += count;
        Ok(())
    }

    fn table(&mut self, name: &str) -> Result<Vec<Row>, DriverError> {
        if name != "note" {
            return Err(DriverError::failed(format!("no table `{name}`")));
        }
        Ok(self
            .notes
            .iter()
            .map(|n| Row {
                columns: vec![
                    ("id".to_owned(), Some(n.id.clone())),
                    ("title".to_owned(), Some(n.title.clone())),
                    ("slug".to_owned(), Some(n.slug.clone())),
                    ("created_at".to_owned(), Some(pg_time(n.created_at))),
                    ("archived_at".to_owned(), None),
                ],
            })
            .collect())
    }

    fn journal(&mut self) -> Result<Vec<JournalEntry>, DriverError> {
        Ok(std::mem::take(&mut self.journal))
    }
}
