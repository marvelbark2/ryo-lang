//! Support for the black-box tests of the runner (`spec_*.rs`, `overhead.rs`)
//! and for the benchmark.
//!
//! These tests are written from `conformance/README.md`, §1.3, §29.8, the
//! plan's entry for T-CF-01 and the level-4 brief, against the crate's public
//! API only. This module does not use `tests/common/` (the implementer's
//! model of the sample programs). It provides:
//!
//! * [`Cases`]: a temporary directory of case directories, written file by
//!   file, so that every case is loaded through the public loader exactly as
//!   a case writer's would be;
//! * [`Stub`]: a driver whose every answer the test chooses: the diagnostics
//!   of the check, the outcomes of tests, and an [`App`] of request handlers
//!   and functions that record journal entries with positions the test
//!   controls. It logs every operation the runner asks of it, in order;
//! * [`Noop`]: a driver that does no work at all, answering from data built
//!   once, for measuring the runner's own cost (T-CF-01 bench), with
//!   [`write_overhead_suite`] generating cases it passes.

#![allow(dead_code)] // Each test binary uses part of this module.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ryo_base::{Code, Diagnostic, SourceDb, Span, codes};
use ryo_conform::case::{
    Call, CallOutcome, CaseError, CheckOptions, CheckReport, Driver, DriverError, HttpRequest,
    HttpResponse, Input, Instance, Instant, JournalEntry, Mode, ModeSet, Need, Occurrence,
    OutboundService, Output, Program, Row, Setup, StartError, TestOutcome, TestResult, load_case,
};
use ryo_conform::case::{Case, CaseResult, Mismatch, Outcome, Suite, run_case};
use ryo_conform::report::RuleRegistry;

// ───────────────────────────── registries ─────────────────────────────

/// The workspace root.
pub fn workspace() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The real registry, `spec/rules.json`.
pub fn registry() -> RuleRegistry {
    RuleRegistry::load(&workspace().join("spec/rules.json")).expect("spec/rules.json loads")
}

/// The text of `conformance/README.md`, the format's documentation.
pub fn readme() -> String {
    std::fs::read_to_string(workspace().join("conformance/README.md")).expect("README readable")
}

/// A small registry whose sections test numeric ordering: `2.10` after `2.9`,
/// `10.1` after `9.4`. Written out of order on purpose.
pub const MINI_RULES: &str = r#"{
  "format": 1,
  "spec_sha256": "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff",
  "rules": [
    { "id": "R-10.1-1",  "section": "10.1", "kind": "item" },
    { "id": "R-2.10-1",  "section": "2.10", "kind": "item" },
    { "id": "R-2.10-T1-1", "section": "2.10", "kind": "row" },
    { "id": "R-2.9-P1",  "section": "2.9",  "kind": "paragraph" },
    { "id": "R-2.9-1",   "section": "2.9",  "kind": "item" },
    { "id": "R-9.4-1",   "section": "9.4",  "kind": "item" },
    { "id": "R-1.3-1",   "section": "1.3",  "kind": "item" },
    { "id": "R-2.1-1",   "section": "2.1",  "kind": "item" },
    { "id": "R-1.4-P1",  "section": "1.4",  "kind": "paragraph" },
    { "id": "G-LOWER",   "section": "2.4",  "kind": "production" }
  ]
}"#;

/// [`MINI_RULES`] as a registry.
pub fn mini_registry() -> RuleRegistry {
    RuleRegistry::from_json(MINI_RULES).expect("the mini registry is well formed")
}

// ───────────────────────────── case directories ─────────────────────────────

/// A temporary suite root holding case directories written by a test.
pub struct Cases {
    dir: tempfile::TempDir,
}

impl Default for Cases {
    fn default() -> Self {
        Cases::new()
    }
}

impl Cases {
    /// An empty root.
    pub fn new() -> Cases {
        Cases {
            dir: tempfile::tempdir().expect("a temporary directory"),
        }
    }

    /// The root.
    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    /// Writes `id/case.toml`.
    pub fn case(&self, id: &str, toml: &str) -> &Cases {
        self.file(&format!("{id}/case.toml"), toml.as_bytes())
    }

    /// Writes a file at `path` under the root, creating its directories.
    pub fn file(&self, path: &str, bytes: &[u8]) -> &Cases {
        let p = self.dir.path().join(path);
        std::fs::create_dir_all(p.parent().expect("a parent")).expect("mkdir");
        std::fs::write(&p, bytes).expect("write");
        self
    }

    /// Loads the suite under the root against `registry`.
    pub fn load(&self, registry: &RuleRegistry) -> Suite {
        Suite::load(self.root(), registry).expect("the root can be walked")
    }
}

/// The id given to a case loaded by [`load_one`].
pub const ONE_ID: &str = "t/one";

/// Loads one case from `toml` and the other `files` of its directory (paths
/// relative to the case directory), against the real registry.
pub fn load_one(toml: &str, files: &[(&str, &[u8])]) -> Result<Case, CaseError> {
    load_one_with(toml, files, &registry())
}

/// [`load_one`] against `registry`.
pub fn load_one_with(
    toml: &str,
    files: &[(&str, &[u8])],
    registry: &RuleRegistry,
) -> Result<Case, CaseError> {
    let cases = Cases::new();
    cases.case(ONE_ID, toml);
    for (path, bytes) in files {
        cases.file(&format!("{ONE_ID}/{path}"), bytes);
    }
    load_case(&cases.root().join(ONE_ID), ONE_ID, registry)
}

// ───────────────────────────── the stub driver ─────────────────────────────

/// A request handler of an [`App`].
pub type Handler = Arc<dyn Fn(&HttpRequest, &mut Ctx) -> Reply + Send + Sync>;
/// A function of an [`App`].
pub type Func = Arc<dyn Fn(&Call, &mut Ctx) -> CallOutcome + Send + Sync>;
/// What `run_jobs` does in an [`App`].
pub type Jobs = Arc<dyn Fn(&mut Ctx) + Send + Sync>;

/// The state a handler sees: the mode, the clock and the journal.
#[derive(Debug)]
pub struct Ctx {
    /// The mode the instance runs in.
    pub mode: Mode,
    /// The controlled clock.
    pub clock: Instant,
    next: u64,
    journal: Vec<JournalEntry>,
}

impl Ctx {
    /// The next position.
    pub fn tick(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Records `occurrence` at the next position.
    pub fn record(&mut self, occurrence: Occurrence) -> u64 {
        let seq = self.tick();
        self.journal.push(JournalEntry { seq, occurrence });
        seq
    }

    /// Records `occurrence` at the position `seq`, chosen by the test.
    pub fn record_at(&mut self, seq: u64, occurrence: Occurrence) {
        self.next = self.next.max(seq);
        self.journal.push(JournalEntry { seq, occurrence });
    }
}

/// What a handler answers.
#[derive(Debug, Clone, Default)]
pub struct Reply {
    /// The status (0 means 200).
    pub status: u16,
    /// Header fields, in order.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Vec<u8>,
    /// The response's position, if the test chooses it; else the next one,
    /// taken after the handler ran (so what the handler recorded comes first).
    pub seq: Option<u64>,
    /// Occurrences recorded after the response started (like `after_response`).
    pub after: Vec<Occurrence>,
}

impl Reply {
    /// A response with `status`, `headers` and `body`.
    pub fn new(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Reply {
        Reply {
            status,
            headers: headers
                .iter()
                .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
                .collect(),
            body: body.to_vec(),
            seq: None,
            after: Vec::new(),
        }
    }
}

/// A scripted application: what a started program does.
#[derive(Clone, Default)]
pub struct App {
    /// Handlers by method and exact target, in order; the first match answers.
    pub routes: Vec<(String, String, Handler)>,
    /// Functions by name.
    pub functions: BTreeMap<String, Func>,
    /// Application tables by stored name.
    pub tables: BTreeMap<String, Vec<Row>>,
    /// What `run_jobs` does.
    pub jobs: Option<Jobs>,
}

impl App {
    /// Adds a handler for `method target`.
    pub fn route(
        mut self,
        method: &str,
        target: &str,
        h: impl Fn(&HttpRequest, &mut Ctx) -> Reply + Send + Sync + 'static,
    ) -> App {
        self.routes
            .push((method.to_owned(), target.to_owned(), Arc::new(h)));
        self
    }

    /// Adds a handler that always answers `reply`.
    pub fn fixed(self, method: &str, target: &str, reply: Reply) -> App {
        self.route(method, target, move |_, _| reply.clone())
    }

    /// Adds a function.
    pub fn function(
        mut self,
        name: &str,
        f: impl Fn(&Call, &mut Ctx) -> CallOutcome + Send + Sync + 'static,
    ) -> App {
        self.functions.insert(name.to_owned(), Arc::new(f));
        self
    }

    /// Sets what `run_jobs` does.
    pub fn on_run_jobs(mut self, f: impl Fn(&mut Ctx) + Send + Sync + 'static) -> App {
        self.jobs = Some(Arc::new(f));
        self
    }
}

/// A driver whose answers the test sets. Defaults: offers every mode,
/// provides nothing, checks with no diagnostic, and supports neither tests
/// nor starting.
pub struct Stub {
    /// The modes offered.
    pub modes: ModeSet,
    /// The needs provided.
    pub provides: Vec<Need>,
    /// Error diagnostics of the check: a code and a message each.
    pub diagnostics: Vec<(Code, String)>,
    /// The surface of the check.
    pub surface: Option<Vec<u8>>,
    /// If set, the check fails as an implementation failure.
    pub check_fails: Option<DriverError>,
    /// The outcome of `run_tests`, by mode if `tests_by_mode` has the mode;
    /// `None` means unsupported.
    pub tests: Option<Result<Vec<TestOutcome>, StartError>>,
    /// Per-mode overrides of `tests`.
    pub tests_by_mode: BTreeMap<Mode, Result<Vec<TestOutcome>, StartError>>,
    /// The application `start` gives; `None` means unsupported.
    pub app: Option<App>,
    /// If set, `start` fails with this error.
    pub start_fails: Option<StartError>,
    /// Every operation the runner asked for, in order.
    pub log: Mutex<Vec<String>>,
}

impl Default for Stub {
    fn default() -> Self {
        Stub {
            modes: ModeSet::ALL,
            provides: Vec::new(),
            diagnostics: Vec::new(),
            surface: None,
            check_fails: None,
            tests: None,
            tests_by_mode: BTreeMap::new(),
            app: None,
            start_fails: None,
            log: Mutex::new(Vec::new()),
        }
    }
}

impl Stub {
    /// A stub that starts `app`.
    pub fn with_app(app: App) -> Stub {
        Stub {
            app: Some(app),
            ..Stub::default()
        }
    }

    /// A stub whose check reports `diagnostics` (error codes and messages).
    pub fn rejecting(diagnostics: &[(Code, &str)]) -> Stub {
        Stub {
            diagnostics: diagnostics
                .iter()
                .map(|(c, m)| (*c, (*m).to_owned()))
                .collect(),
            ..Stub::default()
        }
    }

    /// A stub whose `run_tests` reports `tests` in every mode.
    pub fn testing(tests: Vec<TestOutcome>) -> Stub {
        Stub {
            tests: Some(Ok(tests)),
            ..Stub::default()
        }
    }

    fn note(&self, line: String) {
        self.log.lock().expect("log").push(line);
    }

    /// The operations logged so far.
    pub fn logged(&self) -> Vec<String> {
        self.log.lock().expect("log").clone()
    }

    /// The logged operations that start with `prefix`.
    pub fn logged_with(&self, prefix: &str) -> Vec<String> {
        self.logged()
            .into_iter()
            .filter(|l| l.starts_with(prefix))
            .collect()
    }
}

/// A diagnostic of `code` in a one-file database.
pub fn diagnostic(code: Code, message: &str) -> Diagnostic {
    let mut db = SourceDb::new();
    let file = db.add("main.ryo", "x").expect("add");
    Diagnostic::new(code, Span::empty(file, 0), message)
}

/// A passed test called `name`.
pub fn passed(name: &str) -> TestOutcome {
    TestOutcome {
        name: name.to_owned(),
        result: TestResult::Passed,
    }
}

/// A test called `name` that ended with `result`.
pub fn ended(name: &str, result: TestResult) -> TestOutcome {
    TestOutcome {
        name: name.to_owned(),
        result,
    }
}

fn input_text(input: Option<&Input>) -> String {
    match input {
        None => "-".to_owned(),
        Some(Input::Text(t)) => format!("text:{t}"),
        Some(Input::Bytes(b)) => format!("bytes:{}", hex(b)),
    }
}

/// Lower-case hex of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Driver for Stub {
    fn modes(&self) -> ModeSet {
        self.modes
    }

    fn provides(&self, need: Need) -> bool {
        self.provides.contains(&need)
    }

    fn check(&self, program: &Program, options: &CheckOptions) -> Result<CheckReport, DriverError> {
        self.note(format!(
            "check files={} database={}",
            program.files().len(),
            options.database
        ));
        if let Some(e) = &self.check_fails {
            return Err(e.clone());
        }
        Ok(CheckReport {
            diagnostics: self
                .diagnostics
                .iter()
                .map(|(c, m)| diagnostic(*c, m))
                .collect(),
            surface: self.surface.clone(),
        })
    }

    fn run_tests(
        &self,
        _program: &Program,
        mode: Mode,
        setup: &Setup,
    ) -> Result<Vec<TestOutcome>, StartError> {
        self.note(format!("run_tests {} db={}", mode.name(), setup.database));
        if let Some(r) = self.tests_by_mode.get(&mode) {
            return r.clone();
        }
        match &self.tests {
            Some(r) => r.clone(),
            None => Err(StartError::Driver(DriverError::unsupported("run_tests"))),
        }
    }

    fn start<'d>(
        &'d self,
        _program: &Program,
        mode: Mode,
        setup: &Setup,
        _outbound: Arc<dyn OutboundService>,
    ) -> Result<Box<dyn Instance + 'd>, StartError> {
        self.note(format!(
            "start {} clock={} seed={} db={} env={:?}",
            mode.name(),
            setup.clock.unix_micros(),
            setup.seed,
            setup.database,
            setup.env
        ));
        if let Some(e) = &self.start_fails {
            return Err(e.clone());
        }
        let Some(app) = &self.app else {
            return Err(StartError::Driver(DriverError::unsupported("start")));
        };
        Ok(Box::new(StubInstance {
            stub: self,
            app: app.clone(),
            ctx: Ctx {
                mode,
                clock: setup.clock,
                next: 0,
                journal: Vec::new(),
            },
        }))
    }
}

struct StubInstance<'d> {
    stub: &'d Stub,
    app: App,
    ctx: Ctx,
}

impl StubInstance<'_> {
    fn answer(&mut self, request: &HttpRequest) -> HttpResponse {
        let handler = self
            .app
            .routes
            .iter()
            .find(|(m, t, _)| *m == request.method && *t == request.target)
            .map(|(_, _, h)| h.clone());
        let reply = match handler {
            Some(h) => h(request, &mut self.ctx),
            None => Reply::new(404, &[], b""),
        };
        let seq = match reply.seq {
            Some(s) => {
                self.ctx.next = self.ctx.next.max(s);
                s
            }
            None => self.ctx.tick(),
        };
        for o in reply.after {
            self.ctx.record(o);
        }
        HttpResponse {
            seq,
            status: if reply.status == 0 { 200 } else { reply.status },
            headers: reply.headers,
            body: reply.body,
        }
    }
}

impl Instance for StubInstance<'_> {
    fn call(&mut self, call: &Call) -> Result<CallOutcome, DriverError> {
        self.stub.note(format!(
            "call {} {} commit={}",
            call.function,
            input_text(call.input.as_ref()),
            call.commit
        ));
        match self.app.functions.get(&call.function).cloned() {
            Some(f) => Ok(f(call, &mut self.ctx)),
            None => Ok(CallOutcome::Faulted {
                name: "no_such_function".to_owned(),
            }),
        }
    }

    fn request(&mut self, request: &HttpRequest) -> Result<HttpResponse, DriverError> {
        self.stub.note(format!(
            "request {} {} headers={:?} body={}",
            request.method,
            request.target,
            request.headers,
            String::from_utf8_lossy(&request.body)
        ));
        Ok(self.answer(request))
    }

    fn request_all(&mut self, requests: &[HttpRequest]) -> Result<Vec<HttpResponse>, DriverError> {
        let targets: Vec<&str> = requests.iter().map(|r| r.target.as_str()).collect();
        self.stub.note(format!("request_all {targets:?}"));
        Ok(requests.iter().map(|r| self.answer(r)).collect())
    }

    fn advance(&mut self, by: Duration) -> Result<(), DriverError> {
        self.stub.note(format!("advance {}ms", by.as_millis()));
        let micros = i64::try_from(by.as_micros()).expect("small");
        self.ctx.clock = self.ctx.clock.offset_by(micros).expect("in range");
        Ok(())
    }

    fn run_jobs(&mut self) -> Result<(), DriverError> {
        self.stub.note("run_jobs".to_owned());
        if let Some(j) = self.app.jobs.clone() {
            j(&mut self.ctx);
        }
        Ok(())
    }

    fn refuse_commits(&mut self, count: u32) -> Result<(), DriverError> {
        self.stub.note(format!("refuse_commits {count}"));
        Ok(())
    }

    fn table(&mut self, name: &str) -> Result<Vec<Row>, DriverError> {
        self.stub.note(format!("table {name}"));
        Ok(self.app.tables.get(name).cloned().unwrap_or_default())
    }

    fn journal(&mut self) -> Result<Vec<JournalEntry>, DriverError> {
        let mut taken = std::mem::take(&mut self.ctx.journal);
        taken.sort_by_key(|e| e.seq);
        Ok(taken)
    }
}

/// A commit of `tables`.
pub fn commit(tables: &[&str]) -> Occurrence {
    Occurrence::Commit {
        tables: tables.iter().map(|t| (*t).to_owned()).collect(),
    }
}

/// A stored event.
pub fn event(name: &str, value: &str) -> Occurrence {
    Occurrence::Event {
        name: name.to_owned(),
        value: value.to_owned(),
    }
}

/// A function returning the JSON `json`.
pub fn returns_json(json: &str) -> impl Fn(&Call, &mut Ctx) -> CallOutcome + Send + Sync + 'static {
    let json = json.to_owned();
    move |_, _| CallOutcome::Returned(Output::Json(json.clone()))
}

// ───────────────────────────── the no-op driver ─────────────────────────────

/// A driver that does nothing: every answer is built once, in [`Noop::new`].
/// It offers every mode and provides every need. Its check reports one
/// `SRC0001` (rule `R-2.1-1`) for a program whose `main.ryo` begins with
/// `reject`, and nothing otherwise; `run_tests` reports one passing test,
/// `t`; every request is answered `200` with `content-type: text/plain`
/// and the body `ok`; every call returns the JSON `"ok"`; nothing is ever
/// recorded in the journal.
pub struct Noop {
    rejected: CheckReport,
    accepted: CheckReport,
    tests: Vec<TestOutcome>,
}

impl Default for Noop {
    fn default() -> Self {
        Noop::new()
    }
}

impl Noop {
    /// The driver.
    pub fn new() -> Noop {
        Noop {
            rejected: CheckReport {
                diagnostics: vec![diagnostic(codes::SRC0001, "invalid UTF-8")],
                surface: None,
            },
            accepted: CheckReport {
                diagnostics: Vec::new(),
                surface: Some(b"surface\n".to_vec()),
            },
            tests: vec![passed("t")],
        }
    }
}

impl Driver for Noop {
    fn modes(&self) -> ModeSet {
        ModeSet::ALL
    }

    fn provides(&self, _need: Need) -> bool {
        true
    }

    fn check(
        &self,
        program: &Program,
        _options: &CheckOptions,
    ) -> Result<CheckReport, DriverError> {
        let reject = program
            .file("main.ryo")
            .is_some_and(|f| f.starts_with(b"reject"));
        Ok(if reject {
            self.rejected.clone()
        } else {
            self.accepted.clone()
        })
    }

    fn run_tests(
        &self,
        _program: &Program,
        _mode: Mode,
        _setup: &Setup,
    ) -> Result<Vec<TestOutcome>, StartError> {
        Ok(self.tests.clone())
    }

    fn start<'d>(
        &'d self,
        _program: &Program,
        _mode: Mode,
        _setup: &Setup,
        _outbound: Arc<dyn OutboundService>,
    ) -> Result<Box<dyn Instance + 'd>, StartError> {
        Ok(Box::new(NoopInstance { next: 0 }))
    }
}

struct NoopInstance {
    next: u64,
}

impl NoopInstance {
    fn response(&mut self) -> HttpResponse {
        self.next += 1;
        HttpResponse {
            seq: self.next,
            status: 200,
            headers: vec![("content-type".to_owned(), "text/plain".to_owned())],
            body: b"ok".to_vec(),
        }
    }
}

impl Instance for NoopInstance {
    fn call(&mut self, _call: &Call) -> Result<CallOutcome, DriverError> {
        Ok(CallOutcome::Returned(Output::Json("\"ok\"".to_owned())))
    }

    fn request(&mut self, _request: &HttpRequest) -> Result<HttpResponse, DriverError> {
        Ok(self.response())
    }

    fn request_all(&mut self, requests: &[HttpRequest]) -> Result<Vec<HttpResponse>, DriverError> {
        Ok(requests.iter().map(|_| self.response()).collect())
    }

    fn advance(&mut self, _by: Duration) -> Result<(), DriverError> {
        Ok(())
    }

    fn run_jobs(&mut self) -> Result<(), DriverError> {
        Ok(())
    }

    fn journal(&mut self) -> Result<Vec<JournalEntry>, DriverError> {
        Ok(Vec::new())
    }
}

/// Rules of the real registry used by the generated cases, one per kind.
const OVERHEAD_RULES: [&str; 4] = ["R-29.6-1", "R-2.1-1", "R-26.4-T1-8", "R-1.3-7"];

/// Writes `per_kind` cases of each of the four kinds under `root`, each of a
/// realistic size, all of which [`Noop`] passes in every mode: an accept case
/// with tests, warnings and a surface; a reject case; a vectors case with
/// eight vectors; a script case with twelve steps (requests with captures,
/// a concurrent pair, clock and job steps, journal expectations and an
/// order). Returns the number of cases written.
pub fn write_overhead_suite(root: &Path, per_kind: usize) -> usize {
    let w = |path: String, bytes: &[u8]| {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(p, bytes).expect("write");
    };
    for i in 0..per_kind {
        let id = format!("accept/c{i:04}");
        w(
            format!("{id}/case.toml"),
            format!(
                "kind = \"accept\"\ntitle = \"accept {i}\"\nrules = [\"{}\"]\n\n[expect]\nwarnings = []\nsurface = \"expect/ryo.surface\"\ntests = \"pass\"\n",
                OVERHEAD_RULES[0]
            )
            .as_bytes(),
        );
        w(format!("{id}/expect/ryo.surface"), b"surface\n");
        w(
            format!("{id}/package/main.ryo"),
            b"test \"t\" { expect(true) }\n",
        );

        let id = format!("reject/c{i:04}");
        w(
            format!("{id}/case.toml"),
            format!(
                "kind = \"reject\"\nrules = [\"{0}\"]\n\n[expect]\nrejected_by = [\"{0}\"]\nwarnings = []\n",
                OVERHEAD_RULES[1]
            )
            .as_bytes(),
        );
        w(format!("{id}/package/main.ryo"), b"reject \xff\n");

        let id = format!("vectors/c{i:04}");
        let mut v = format!(
            "kind = \"vectors\"\nrules = [\"{}\"]\n\n[vectors]\nsubject = \"f\"\n",
            OVERHEAD_RULES[2]
        );
        for n in 0..8 {
            v.push_str(&format!(
                "\n[[vector]]\nname = \"v{n}\"\ninput = {{ text = \"input number {n}\" }}\nreturns = {{ json = '\"ok\"' }}\n"
            ));
        }
        w(format!("{id}/case.toml"), v.as_bytes());
        w(
            format!("{id}/package/main.ryo"),
            b"fn f(s: str) -> str { \"ok\" }\n",
        );

        let id = format!("script/c{i:04}");
        let script = format!(
            r#"kind = "script"
rules = ["{rule}"]

[setup]
clock = 2026-03-01T09:00:00Z
env = {{ API_KEY = "k" }}

[[step]]
request = {{ method = "POST", target = "/notes", headers = [["accept", "text/plain"]], body = {{ json = '{{"title":"Hi"}}' }}, label = "first" }}
expect = {{ status = 200, headers = [["content-type", "text/plain"]], body = {{ text = "{{{{?word}}}}" }} }}

[[step]]
request = {{ target = "/notes/{{{{word}}}}", label = "second" }}
expect = {{ status = 200, headers_include = [["content-type", "text/{{{{*}}}}"]], headers_absent = ["set-cookie"], body = {{ text = "{{{{word}}}}" }} }}

[[step]]
concurrent = [{{ target = "/a" }}, {{ target = "/b" }}]
expect_any_order = [{{ status = 200, body = {{ text = "ok" }} }}, {{ status = 200 }}]

[[step]]
advance_ms = 1000

[[step]]
run_jobs = true

[[step]]
call = "f"
input = {{ text = "x" }}
returns = {{ json = '"ok"' }}

[[step]]
expect_commits = []

[[step]]
expect_events = []

[[step]]
expect_jobs = []

[[step]]
expect_mail = []

[[step]]
expect_order = ["first", "second"]

[[step]]
request = {{ target = "/last" }}
expect = {{ status = 200, body = {{ text = "ok" }} }}
"#,
            rule = OVERHEAD_RULES[3]
        );
        w(format!("{id}/case.toml"), script.as_bytes());
        w(format!("{id}/package/main.ryo"), b"get \"/\" { \"ok\" }\n");
    }
    per_kind * 4
}

// ───────────────────────────── running ─────────────────────────────

/// Files of a case directory: paths relative to it, and contents.
pub type Files<'a> = &'a [(&'a str, &'a [u8])];

/// Loads one case (it must load) and runs it in every mode against `driver`.
pub fn run_toml(toml: &str, files: Files, driver: &dyn Driver) -> CaseResult {
    run_toml_in(toml, files, driver, ModeSet::ALL)
}

/// [`run_toml`] in `modes`.
pub fn run_toml_in(toml: &str, files: Files, driver: &dyn Driver, modes: ModeSet) -> CaseResult {
    let case = load_one(toml, files).unwrap_or_else(|e| panic!("the case loads: {}", e.message));
    run_case(&case, driver, modes)
}

/// Each mode's name with its outcome's name.
pub fn outcomes(r: &CaseResult) -> Vec<(&'static str, &'static str)> {
    r.modes
        .iter()
        .map(|m| (m.mode.name(), m.outcome.name()))
        .collect()
}

/// The given outcome in each of the four modes.
pub fn all_modes(outcome: &'static str) -> Vec<(&'static str, &'static str)> {
    Mode::ALL.iter().map(|m| (m.name(), outcome)).collect()
}

/// Every detail of the check and the modes, for messages.
pub fn details(r: &CaseResult) -> String {
    let mut out = format!("check: {} {}", r.check.name(), r.check.detail());
    for m in &r.modes {
        out.push_str(&format!(
            "\n{}: {} {}",
            m.mode.name(),
            m.outcome.name(),
            m.outcome.detail()
        ));
    }
    if let Some(d) = &r.divergence {
        out.push_str(&format!("\ndivergence: {d:?}"));
    }
    out
}

/// The mismatches of a failed outcome (empty otherwise).
pub fn mismatches(o: &Outcome) -> Vec<Mismatch> {
    match o {
        Outcome::Failed(m) => m.clone(),
        _ => Vec::new(),
    }
}
