//! What the second review of T-CF-01 found, each pinned here:
//!
//! * the head of an opened stream or socket is in the transcript, without
//!   the handshake fields that differ between HTTP versions;
//! * within a step, the order of the response and what was recorded is in
//!   the transcript, so a mode that commits before the response and one that
//!   commits after it diverge; a concurrent step is compared without order;
//! * a capture is bound once its expectation has matched: a use elsewhere in
//!   the same expectation is refused at load, for every kind that can capture
//!   in one part and read in another, while later steps and the later
//!   entries of an ordered list may use it;
//! * an expected `vary` naming `Accept-Encoding`, and methods that are not
//!   upper case, are refused at load;
//! * mail's sender and reply address are observed, and so is what a
//!   vector's call records;
//! * the report gives each section's pass rate, and its summary leaves case
//!   errors out.
//!
//! And what the final review found: a `Vary` field is compared in one form
//! whether or not the response was compressed, and an expected `vary` not
//! written in that form is refused at load.

mod common;

use std::sync::Arc;

use common::{registry, write_files};
use ryo_conform::case::{
    Call, CallOutcome, CaseResult, CheckOptions, CheckReport, ConnId, ConnKind, Driver,
    DriverError, HttpRequest, HttpResponse, Instance, JournalEntry, Mail, Mode, ModeSet,
    Occurrence, Opened, OutboundRequest, OutboundService, Output, Program, RunOptions, Setup,
    StartError, Suite, run_case, run_suite,
};
use ryo_conform::report::{Report, RuleRegistry};

// ── A driver whose every answer the test writes ─────────────────────────────

/// What the program does for one request, in one mode.
#[derive(Debug, Clone, Default)]
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// Recorded before the response (or the connection's head) starts.
    before: Vec<Occurrence>,
    /// Recorded after it.
    after: Vec<Occurrence>,
}

fn reply(status: u16) -> Reply {
    Reply {
        status,
        ..Reply::default()
    }
}

impl Reply {
    fn header(mut self, name: &str, value: &str) -> Reply {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    fn body(mut self, body: &str) -> Reply {
        self.body = body.as_bytes().to_vec();
        self
    }

    fn before(mut self, o: Occurrence) -> Reply {
        self.before.push(o);
        self
    }

    fn after(mut self, o: Occurrence) -> Reply {
        self.after.push(o);
        self
    }
}

type Respond = dyn Fn(Mode, &HttpRequest) -> Reply + Send + Sync;

/// Answers every request with what `respond` says for the mode.
struct Scripted {
    respond: Box<Respond>,
    journal: bool,
}

impl Scripted {
    fn new(respond: impl Fn(Mode, &HttpRequest) -> Reply + Send + Sync + 'static) -> Scripted {
        Scripted {
            respond: Box::new(respond),
            journal: true,
        }
    }

    /// The same, with no journal (`journal` is unsupported), as most
    /// drivers are at first.
    fn without_journal(self) -> Scripted {
        Scripted {
            journal: false,
            ..self
        }
    }
}

impl Driver for Scripted {
    fn modes(&self) -> ModeSet {
        ModeSet::ALL
    }

    fn check(&self, _: &Program, _: &CheckOptions) -> Result<CheckReport, DriverError> {
        Ok(CheckReport::default())
    }

    fn start<'d>(
        &'d self,
        _: &Program,
        mode: Mode,
        _: &Setup,
        _: Arc<dyn OutboundService>,
    ) -> Result<Box<dyn Instance + 'd>, StartError> {
        Ok(Box::new(Run {
            driver: self,
            mode,
            seq: 0,
            journal: Vec::new(),
        }))
    }
}

struct Run<'d> {
    driver: &'d Scripted,
    mode: Mode,
    seq: u64,
    journal: Vec<JournalEntry>,
}

impl Run<'_> {
    fn next(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    fn record(&mut self, occurrence: Occurrence) {
        let seq = self.next();
        self.journal.push(JournalEntry { seq, occurrence });
    }

    /// Records what comes before, takes the response's position, records
    /// what comes after.
    fn answer(&mut self, request: &HttpRequest) -> (u64, Reply) {
        let mut r = (self.driver.respond)(self.mode, request);
        for o in std::mem::take(&mut r.before) {
            self.record(o);
        }
        let seq = self.next();
        for o in std::mem::take(&mut r.after) {
            self.record(o);
        }
        (seq, r)
    }
}

impl Instance for Run<'_> {
    /// A call is answered as a request `CALL /<function>` would be, its body
    /// being the JSON returned.
    fn call(&mut self, call: &Call) -> Result<CallOutcome, DriverError> {
        let (_, r) = self.answer(&HttpRequest::new("CALL", &format!("/{}", call.function)));
        let json = String::from_utf8(r.body).expect("UTF-8");
        Ok(CallOutcome::Returned(Output::Json(json)))
    }

    fn request(&mut self, request: &HttpRequest) -> Result<HttpResponse, DriverError> {
        let (seq, r) = self.answer(request);
        Ok(HttpResponse {
            seq,
            status: r.status,
            headers: r.headers,
            body: r.body,
        })
    }

    /// In jit the requests are served in the reverse order: their
    /// interleaving is unspecified (§1.3).
    fn request_all(&mut self, requests: &[HttpRequest]) -> Result<Vec<HttpResponse>, DriverError> {
        let mut order: Vec<usize> = (0..requests.len()).collect();
        if self.mode == Mode::Jit {
            order.reverse();
        }
        let mut out: Vec<Option<HttpResponse>> = vec![None; requests.len()];
        for i in order {
            out[i] = Some(self.request(&requests[i])?);
        }
        Ok(out.into_iter().map(|r| r.expect("each served")).collect())
    }

    fn open(&mut self, request: &HttpRequest, _: ConnKind) -> Result<Opened, DriverError> {
        let (seq, r) = self.answer(request);
        Ok(Opened::Connected {
            conn: ConnId(1),
            seq,
            status: r.status,
            headers: r.headers,
        })
    }

    fn journal(&mut self) -> Result<Vec<JournalEntry>, DriverError> {
        if self.driver.journal {
            Ok(std::mem::take(&mut self.journal))
        } else {
            Err(DriverError::unsupported("journal"))
        }
    }
}

// ── Helpers ─────────────────────────────────────────────────────────────────

fn suite_of(cases: &[(&str, &str)]) -> (tempfile::TempDir, Suite) {
    let dir = tempfile::tempdir().expect("a temporary directory");
    for (id, toml) in cases {
        write_files(&dir.path().join(id), &[("case.toml", toml.as_bytes())]);
    }
    let suite = Suite::load(dir.path(), &registry()).expect("readable");
    (dir, suite)
}

fn run_toml(toml: &str, driver: &dyn Driver) -> CaseResult {
    let (_dir, suite) = suite_of(&[("c", toml)]);
    assert!(suite.errors.is_empty(), "{:#?}", suite.errors);
    run_case(&suite.cases[0], driver, ModeSet::ALL)
}

/// The message of the case error that loading `toml` gives.
fn load_error(toml: &str) -> String {
    let (_dir, suite) = suite_of(&[("c", toml)]);
    assert!(suite.cases.is_empty(), "loaded: {toml}");
    suite.errors[0].message.clone()
}

fn line_starting<'l>(lines: &'l [String], prefix: &str) -> (usize, &'l str) {
    lines
        .iter()
        .enumerate()
        .find(|(_, l)| l.starts_with(prefix))
        .map(|(i, l)| (i, l.as_str()))
        .unwrap_or_else(|| panic!("no line starts with {prefix:?}: {lines:#?}"))
}

fn commit() -> Occurrence {
    Occurrence::Commit {
        tables: vec!["notes".into()],
    }
}

fn event(name: &str, value: &str) -> Occurrence {
    Occurrence::Event {
        name: name.to_owned(),
        value: value.to_owned(),
    }
}

const HEAD: &str = "kind = \"script\"\nrules = [\"R-1.3-2\"]\nmodes = [\"vm\", \"jit\"]\n";

fn script(steps: &str) -> String {
    format!("{HEAD}{steps}")
}

const REQUEST: &str = "[[step]]\nrequest = { target = \"/x\" }\nexpect = { status = 200 }\n";
const STREAM: &str = "[[step]]\nopen = { conn = \"s\", target = \"/s\" }\n";
const SOCKET: &str = "[[step]]\nconnect = { conn = \"c\", target = \"/c\" }\n";

// ── Heads of opened connections ─────────────────────────────────────────────

/// The review's probe P2: a stream whose content type differs between modes
/// passed with no divergence, as only `opened s 200` was written.
#[test]
fn the_head_of_an_opened_stream_is_compared_across_modes() {
    let differing = Scripted::new(|mode, _| {
        let kind = if mode == Mode::Jit {
            "text/plain"
        } else {
            "text/event-stream"
        };
        reply(200).header("Content-Type", kind)
    });
    let r = run_toml(&script(STREAM), &differing);
    assert!(r.modes.iter().all(|m| m.outcome.is_pass()), "{r:#?}");
    let d = r.divergence.as_ref().expect("the heads differ");
    assert_eq!((d.first, d.second), (Mode::Vm, Mode::Jit));
    assert!(
        d.left.contains("text/event-stream") && d.right.contains("text/plain"),
        "{d:#?}"
    );
    assert!(!r.passed());

    let same = Scripted::new(|_, _| reply(200).header("Content-Type", "text/event-stream"));
    let r = run_toml(&script(STREAM), &same);
    assert!(r.passed(), "{r:#?}");
    let (_, line) = line_starting(r.modes[0].transcript.lines(), "  opened");
    assert_eq!(line, "  opened s 200 [content-type: text/event-stream]");
}

/// A socket's handshake over HTTP/1.1 (RFC 6455) carries `Upgrade`,
/// `Connection` and `Sec-WebSocket-Accept`, and over HTTP/2 (RFC 8441)
/// none of them; the frames' extensions and version belong to the transport.
/// Modes that differ only there do not diverge, and no expectation may name
/// those fields; a field of the program's own is still compared.
#[test]
fn the_handshake_fields_that_differ_between_http_versions_are_never_compared() {
    let versions = Scripted::new(|mode, _| {
        let r = reply(101);
        if mode == Mode::Vm {
            r.header("Upgrade", "websocket")
                .header("Connection", "Upgrade")
                .header("Sec-WebSocket-Accept", "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=")
                .header("Sec-WebSocket-Extensions", "permessage-deflate")
                .header("Sec-WebSocket-Version", "13")
        } else {
            r
        }
    });
    let r = run_toml(&script(SOCKET), &versions);
    assert!(r.passed(), "{r:#?}");
    let (_, line) = line_starting(r.modes[0].transcript.lines(), "  opened");
    assert_eq!(line, "  opened c 101 []");

    let protocol = Scripted::new(|mode, _| {
        let r = reply(101);
        if mode == Mode::Jit {
            r.header("Sec-WebSocket-Protocol", "chat")
        } else {
            r
        }
    });
    let r = run_toml(&script(SOCKET), &protocol);
    let d = r.divergence.as_ref().expect("a field of the program's own");
    assert!(d.right.contains("sec-websocket-protocol: chat"), "{d:#?}");

    for field in [
        "upgrade",
        "Sec-WebSocket-Accept",
        "sec-websocket-extensions",
        "sec-websocket-version",
        "proxy-connection",
    ] {
        let toml = script(&format!(
            "{SOCKET}expect = {{ status = 101, headers_include = [[\"{field}\", \"x\"]] }}\n"
        ));
        let e = load_error(&toml);
        assert!(e.contains("it is never compared"), "{field}: {e}");
    }
}

// ── Order within a step ─────────────────────────────────────────────────────

/// The review's probe P4: §12.5 commits before the response, and §1.3(7)
/// makes that order observable. A mode that commits after the response
/// passed with no divergence, as the response was always written first.
#[test]
fn the_order_of_a_commit_and_the_response_is_compared_across_modes() {
    let steps = "[[step]]\nrequest = { method = \"POST\", target = \"/notes\" }\nexpect = { status = 201 }\n[[step]]\nexpect_commits = [{}]\n";
    let in_order = Scripted::new(|_, _| reply(201).before(commit()));
    let r = run_toml(&script(steps), &in_order);
    assert!(r.passed(), "{r:#?}");
    let lines = r.modes[0].transcript.lines();
    assert!(
        line_starting(lines, "  commit").0 < line_starting(lines, "  response").0,
        "{lines:#?}"
    );

    let late = Scripted::new(|mode, _| {
        if mode == Mode::Jit {
            reply(201).after(commit())
        } else {
            reply(201).before(commit())
        }
    });
    let r = run_toml(&script(steps), &late);
    assert!(
        r.modes.iter().all(|m| m.outcome.is_pass()),
        "each mode alone meets the case: {r:#?}"
    );
    let d = r.divergence.as_ref().expect("the order differs");
    assert_eq!((d.first, d.second), (Mode::Vm, Mode::Jit));
    assert!(
        d.left.starts_with("  commit") && d.right.starts_with("  response 201"),
        "{d:#?}"
    );
    assert!(!r.passed());

    // Across two kinds of entry as well, and for a connection's head.
    let events = Scripted::new(|mode, _| {
        let (a, b) = (event("Created", "{}"), commit());
        if mode == Mode::Jit {
            reply(200).after(b).after(a)
        } else {
            reply(200).after(a).after(b)
        }
    });
    assert!(run_toml(&script(REQUEST), &events).divergence.is_some());
    let head = Scripted::new(|mode, _| {
        if mode == Mode::Jit {
            reply(200).after(commit())
        } else {
            reply(200).before(commit())
        }
    });
    let r = run_toml(&script(STREAM), &head);
    let d = r
        .divergence
        .as_ref()
        .expect("commit and head in another order");
    assert!(
        d.left.starts_with("  commit") && d.right.starts_with("  opened s 200"),
        "{d:#?}"
    );
}

/// The interleaving of concurrent requests is unspecified (§1.3): the jit
/// mode of the double serves them in the reverse order, and the step's lines
/// are compared without their order.
#[test]
fn a_concurrent_step_is_compared_without_the_order_of_its_requests() {
    let steps = "[[step]]\nconcurrent = [{ target = \"/a\" }, { target = \"/b\" }]\nexpect_any_order = [{ status = 200 }, { status = 200 }]\n";
    let served = Scripted::new(|_, req| {
        reply(200)
            .body(&req.target)
            .before(event("Saw", &format!("\"{}\"", req.target)))
    });
    let r = run_toml(&script(steps), &served);
    assert!(r.passed(), "{r:#?}");
}

/// A driver without a journal still has its responses compared.
#[test]
fn a_response_is_in_the_transcript_when_the_driver_keeps_no_journal() {
    let bodies =
        Scripted::new(|mode, _| reply(200).body(if mode == Mode::Jit { "b" } else { "a" }))
            .without_journal();
    let r = run_toml(&script(REQUEST), &bodies);
    let d = r.divergence.as_ref().expect("the bodies differ");
    assert!(
        d.left.starts_with("  response 200") && d.left.ends_with("\"a\""),
        "{d:#?}"
    );
}

/// `mail.send` takes `reply_to` (§26.13), and the sender comes from
/// `mail.from` (§25.2): both are in the transcript.
#[test]
fn the_sender_and_the_reply_address_of_mail_are_observed() {
    let mail = |reply_to: Option<&str>| {
        Occurrence::Mail(Mail {
            from: Some("app@case.test".into()),
            to: "a@case.test".into(),
            cc: vec![],
            bcc: vec![],
            reply_to: reply_to.map(Into::into),
            subject: "Hi".into(),
            body: "Hello".into(),
            html: false,
        })
    };
    let differing = Scripted::new(move |mode, _| {
        reply(200).after(mail(if mode == Mode::Jit {
            None
        } else {
            Some("help@case.test")
        }))
    });
    let r = run_toml(&script(REQUEST), &differing);
    let d = r.divergence.as_ref().expect("the reply addresses differ");
    assert!(
        d.left.contains("mail from \"app@case.test\"")
            && d.left.contains("reply_to \"help@case.test\"")
            && d.right.contains("reply_to none"),
        "{d:#?}"
    );
}

/// A vector's call may record an outbound request even though its
/// transaction is rolled back; what it records is compared across modes,
/// though no vector asserts it.
#[test]
fn what_a_vector_call_records_is_compared_across_modes() {
    let toml = "kind = \"vectors\"\nrules = [\"R-1.3-5\"]\nmodes = [\"vm\", \"jit\"]\n[[vector]]\nname = \"v\"\ncall = \"f\"\nreturns = { json = \"1\" }\n";
    let outbound = |url: &str| {
        Occurrence::Outbound(OutboundRequest {
            method: "POST".into(),
            url: url.into(),
            headers: vec![],
            body: vec![],
        })
    };
    let same = Scripted::new(move |_, _| reply(200).body("1").after(outbound("https://a.test/")));
    let r = run_toml(toml, &same);
    assert!(r.passed(), "{r:#?}");
    let (_, line) = line_starting(r.modes[0].transcript.lines(), "  outbound");
    assert_eq!(line, "  outbound POST https://a.test/ [] \"\"");

    let differing = Scripted::new(move |mode, _| {
        let url = if mode == Mode::Jit {
            "https://b.test/"
        } else {
            "https://a.test/"
        };
        reply(200).body("1").after(outbound(url))
    });
    let r = run_toml(toml, &differing);
    assert!(r.modes.iter().all(|m| m.outcome.is_pass()), "{r:#?}");
    let d = r
        .divergence
        .as_ref()
        .expect("the calls record different requests");
    assert!(
        d.left.contains("https://a.test/") && d.right.contains("https://b.test/"),
        "{d:#?}"
    );

    // Without a journal, the vectors still run and pass.
    let r = run_toml(
        toml,
        &Scripted::new(|_, _| reply(200).body("1")).without_journal(),
    );
    assert!(r.passed(), "{r:#?}");
}

// ── When a capture binds ────────────────────────────────────────────────────

/// The review's probe P1: a capture in one part of an expectation used in a
/// later part of the same expectation loaded, then failed in every mode with
/// a plain mismatch, because the runner matches every part against the
/// variables bound before the expectation. The loader now refuses it, for
/// every kind with two parts that can capture and read.
#[test]
fn a_capture_is_not_used_within_the_expectation_that_captures_it() {
    let cases = [
        (
            "a response header and the body",
            "[[step]]\nrequest = { method = \"POST\", target = \"/notes\" }\nexpect = { status = 201, headers_include = [[\"location\", \"/notes/{{?id}}\"]], body = { json = '{\"id\":\"{{id}}\"}' } }\n",
        ),
        (
            "two header fields of a response",
            "[[step]]\nrequest = { target = \"/x\" }\nexpect = { headers_include = [[\"location\", \"/notes/{{?id}}\"], [\"link\", \"{{id}}\"]] }\n",
        ),
        (
            "a stream's head and its first header",
            "[[step]]\nopen = { conn = \"s\", target = \"/s\" }\nexpect = { headers = [[\"x-a\", \"{{?a}}\"], [\"x-b\", \"{{a}}\"]] }\n",
        ),
        (
            "an outbound URL and its body",
            "[[step]]\nexpect_outbound = [{ url = \"https://pay.test/{{?k}}\", body = { text = \"{{k}}\" } }]\n",
        ),
        (
            "an outbound URL and a header",
            "[[step]]\nexpect_outbound = [{ url = \"https://pay.test/{{?k}}\", headers_include = [[\"x-key\", \"{{k}}\"]] }]\n",
        ),
        (
            "a published key and its message",
            "[[step]]\nexpect_published = [{ key = '\"{{?room}}\"', message = '{\"room\":\"{{room}}\"}' }]\n",
        ),
        (
            "mail's recipient and subject",
            "[[step]]\nexpect_mail = [{ to = \"{{?who}}\", subject = \"Hi {{who}}\" }]\n",
        ),
        (
            "mail's subject and body",
            "[[step]]\nexpect_mail = [{ subject = \"{{?s}}\", body = \"{{s}}\" }]\n",
        ),
    ];
    let mut bad = Vec::new();
    for (what, steps) in cases {
        let e = load_error(&script(steps));
        if !e.contains("is captured by this same expectation") {
            bad.push(format!("{what}: {e}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// A capture serves the steps after it and, in a list matched in order, the
/// entries after it: the runner binds it at those points, as the loader
/// does.
#[test]
fn a_capture_serves_the_next_step_and_the_later_entries_of_an_ordered_list() {
    let steps = "[[step]]\nrequest = { method = \"POST\", target = \"/notes\" }\nexpect = { status = 201, headers_include = [[\"location\", \"/notes/{{?id}}\"]] }\n[[step]]\nexpect_events = [{ event = \"Created\", value = '{\"id\":\"{{?eid}}\"}' }, { event = \"Indexed\", value = '{\"id\":\"{{eid}}\"}' }]\nordered = true\n[[step]]\nrequest = { target = \"/notes/{{id}}\" }\nexpect = { status = 200, body = { text = \"{{eid}}\" } }\n";
    let app = Scripted::new(|_, req| match (req.method.as_str(), req.target.as_str()) {
        ("POST", "/notes") => reply(201)
            .header("Location", "/notes/7")
            .after(event("Created", "{\"id\":\"7\"}"))
            .after(event("Indexed", "{\"id\":\"7\"}")),
        ("GET", "/notes/7") => reply(200).body("7"),
        _ => reply(404),
    });
    let r = run_toml(&script(steps), &app);
    assert!(r.passed(), "{r:#?}");

    // The same with the second event naming another note fails as a
    // mismatch of the implementation, not as a defect.
    let other = Scripted::new(|_, req| match (req.method.as_str(), req.target.as_str()) {
        ("POST", "/notes") => reply(201)
            .header("Location", "/notes/7")
            .after(event("Created", "{\"id\":\"7\"}"))
            .after(event("Indexed", "{\"id\":\"8\"}")),
        ("GET", "/notes/7") => reply(200).body("7"),
        _ => reply(404),
    });
    let r = run_toml(&script(steps), &other);
    let outcome = r.outcome_in(Mode::Vm).expect("ran");
    assert_eq!(outcome.name(), "failed", "{outcome:?}");
    assert!(
        outcome.detail().contains("step 2 (expect_events)"),
        "{outcome:?}"
    );
}

// ── Expectations that could never hold ──────────────────────────────────────

#[test]
fn expectations_that_could_never_hold_are_refused_at_load() {
    let cases = [
        (
            "vary naming Accept-Encoding",
            "[[step]]\nrequest = { target = \"/\" }\nexpect = { headers_include = [[\"vary\", \"Accept-Encoding\"]] }\n",
            "`Accept-Encoding` member of `vary`",
        ),
        (
            "vary listing it among others",
            "[[step]]\nrequest = { target = \"/\" }\nexpect = { headers = [[\"Vary\", \"Origin, accept-encoding\"]] }\n",
            "`Accept-Encoding` member of `vary`",
        ),
        (
            "vary without the space after a comma",
            "[[step]]\nrequest = { target = \"/\" }\nexpect = { headers_include = [[\"vary\", \"Origin,Cookie\"]] }\n",
            "write `Origin, Cookie`",
        ),
        (
            "vary without members",
            "[[step]]\nrequest = { target = \"/\" }\nexpect = { headers_include = [[\"vary\", \"\"]] }\n",
            "a `vary` field without members is never observed",
        ),
        (
            "a lower-case stub method",
            "[[step]]\nstub = { method = \"post\", url = \"https://pay.test/{{*}}\", status = 200 }\n",
            "stub.method: `post` is not an upper-case method",
        ),
        (
            "a lower-case outbound method",
            "[[step]]\nexpect_outbound = [{ method = \"post\" }]\n",
            "expect_outbound[1].method: `post` is not an upper-case method",
        ),
    ];
    let mut bad = Vec::new();
    for (what, steps, says) in cases {
        let e = load_error(&script(steps));
        if !e.contains(says) {
            bad.push(format!("{what}: {e}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));

    // Other members of Vary are compared, and may be expected.
    let (_dir, suite) = suite_of(&[(
        "c",
        &script(
            "[[step]]\nrequest = { target = \"/\" }\nexpect = { headers_include = [[\"vary\", \"Origin\"]] }\n",
        ),
    )]);
    assert!(suite.errors.is_empty(), "{:#?}", suite.errors);
}

/// The final review's probe: `Vary` lost its spelling only when compression
/// had added `Accept-Encoding`, so one expectation held for a compressed
/// response or an uncompressed one, never both. Whether a response is
/// compressed is the implementation's choice (§1.3), so both must pass, and
/// modes that differ only there must not diverge.
#[test]
fn vary_compares_alike_whether_or_not_the_response_is_compressed() {
    let steps = "[[step]]\nrequest = { target = \"/x\" }\nexpect = { status = 200, headers_include = [[\"vary\", \"Origin, Cookie\"]] }\n";
    let either = Scripted::new(|mode, _| {
        if mode == Mode::Vm {
            reply(200)
                .header("Content-Encoding", "gzip")
                .header("Vary", "Origin,Cookie,Accept-Encoding")
        } else {
            reply(200).header("Vary", "Origin,Cookie")
        }
    });
    let r = run_toml(&script(steps), &either);
    for m in &r.modes {
        assert!(m.outcome.is_pass(), "{}: {:?}", m.mode, m.outcome);
    }
    assert!(r.divergence.is_none(), "{:#?}", r.divergence);
    assert!(r.passed(), "{r:#?}");
}

// ── The report ──────────────────────────────────────────────────────────────

/// Plan ch. 6.1: a section's pass rate is the share of its cases that pass
/// in each mode. A case dropped as a case error is counted nowhere.
#[test]
fn the_report_gives_each_sections_pass_rate_and_counts_only_the_cases_it_keeps() {
    let ok = script(REQUEST);
    let wrong = script("[[step]]\nrequest = { target = \"/x\" }\nexpect = { status = 201 }\n");
    let elsewhere = "kind = \"script\"\nrules = [\"R-12.5-11\"]\nmodes = [\"vm\", \"jit\"]\n[[step]]\nrequest = { target = \"/x\" }\nexpect = { status = 200 }\n";
    let (_dir, suite) = suite_of(&[("a", &ok), ("b", &wrong), ("c", elsewhere)]);
    assert!(suite.errors.is_empty(), "{:#?}", suite.errors);
    let driver = Scripted::new(|_, _| reply(200));
    let results = run_suite(&suite, &driver, &RunOptions::default());

    let report = Report::new(&registry(), &suite, ModeSet::ALL, Some(&results));
    let section = |n: &str| {
        report
            .sections
            .iter()
            .find(|s| s.section == n)
            .expect("listed")
    };
    for mode in ["vm", "jit"] {
        let rate = section("1.3").pass_rate[mode];
        assert_eq!((rate.passed, rate.of), (1, 2), "{mode}");
        assert_eq!(section("1.3").passed[mode], 0, "the rule fails in one case");
        let rate = section("12.5").pass_rate[mode];
        assert_eq!((rate.passed, rate.of), (1, 1), "{mode}");
    }
    let rate = section("1.3").pass_rate["built"];
    assert_eq!((rate.passed, rate.of), (0, 0), "no case names built");
    let text = report.to_text();
    assert!(text.contains("  vm 0 1/2"), "{text}");

    // Reported against a registry without R-12.5-11, case `c` is a case
    // error, and the summary no longer counts it.
    let small = RuleRegistry::from_json(
        r#"{"format":1,"spec_sha256":"abc","rules":[{"id":"R-1.3-2","section":"1.3","kind":"item"}]}"#,
    )
    .expect("a registry");
    let report = Report::new(&small, &suite, ModeSet::ALL, Some(&results));
    assert_eq!(report.case_errors.len(), 1);
    assert_eq!(report.cases.len(), 2);
    for s in report
        .summary
        .iter()
        .filter(|s| s.mode == "vm" || s.mode == "jit")
    {
        assert_eq!((s.applicable, s.passed, s.failed), (2, 1, 1), "{s:?}");
    }
}
