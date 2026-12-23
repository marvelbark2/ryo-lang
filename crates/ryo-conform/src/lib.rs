//! The conformance case format, runner and report by rule (§1.3, §29.8; task
//! T-CF-01).
//!
//! # What this crate fixes
//!
//! §29.8 makes the conformance suite the specification's executable half: a
//! claim of conformance means passing it in every execution mode. §1.3 says
//! what a case may observe (the rules that reject a program, responses down
//! to their bytes apart from listed fields, database contents after each
//! commit, messages, outbound requests, stored jobs and events, and their
//! order) and lists what is implementation-defined or unspecified. This
//! crate turns those two sections into a contract that every lane writes
//! cases against:
//!
//! * **the case directory format** ([`case::load`], [`case::model`]): a
//!   directory holding `case.toml` (the rules tested, the kind, the modes,
//!   the needs), the program under `package/`, and expectation files. The
//!   format is documented for case writers in `conformance/README.md`;
//! * **four kinds of case**: *accept* (the program checks; optionally the
//!   warnings it must draw, its `ryo.surface` and its tests), *reject* (the program is
//!   rejected by exactly a set of rules, identified by rule ids only,
//!   §1.3(1)), *vectors* (calls of a function with inputs and expected
//!   outputs) and *script* (requests and other steps against the started
//!   program, with expectations on responses, journal entries, tables,
//!   socket messages and their order);
//! * **the execution trait** ([`case::driver`]) that the driver implements:
//!   [`case::Driver`] for checking, testing and starting a program,
//!   [`case::Instance`] for one started program;
//! * **the runner** ([`case::run`]) with the modes `vm`, `vm-shadow`, `jit`
//!   and `built` ([`case::Mode`]). For a case that executes, a mode the
//!   driver does not offer is reported as "mode unavailable", and, once its
//!   program is accepted, a missing need as "need unavailable" and an
//!   operation the driver lacks as "unsupported": none of them is a pass. Nor
//!   is the absence of a result: a case that names only modes the run did not
//!   ask for, or a run of no case, shows nothing and does not pass
//!   (§29.8(3)). A case that does not execute is decided by its check in every
//!   mode (below), with a missing need too, unless it is about what only a
//!   database can answer ([`case::run`]);
//! * **response comparison** per §1.3, ignoring implementation-defined
//!   fields and comparing HTTP messages rather than wire bytes (see
//!   [`case::run`]);
//! * **the report** ([`report`]) by rule and by section against
//!   `spec/rules.json`, listing the rules with cases and those without. A
//!   case naming a rule absent from the registry is a case error.
//!
//! # Consumers
//!
//! * The [adapter](driver) implements [`case::Driver`] over `ryo-driver`: the
//!   check (T-TL-01), and, once they are filled, what runs a program (T-TL-03
//!   and others). Suites run through this crate's own command
//!   (`cargo test -p ryo-conform --test suite`), not through `ryo test`: the
//!   layering lets `ryo-cli` depend only on `ryo-driver`, never on this
//!   crate. The command and CI judge a run by [`report::Report::holds`], for
//!   which cases that wait for a task ([`case::NotYet`]) decide
//!   nothing.
//! * The corpus (T-CF-02) writes accept, vectors and script cases; its
//!   programs paired with the output they must give are accept cases with
//!   tests, and vectors.
//! * The in-memory HTTP transport (T-CF-04, module `http`) carries the
//!   [`case::Instance`] request methods and reuses the script kind.
//! * The fuzzers and the query differ (T-CF-03, T-CF-05) file their findings
//!   as cases; [`case::Transcript`] lets them compare modes.
//! * Mode parity (T-JT-03) reads the pass rate per mode from
//!   [`report::Report::summary`] (whose `passed` excludes diverged cases) and
//!   per section from [`report::SectionEntry::pass_rate`] (plan ch. 6.1),
//!   and a mode's verdict from [`report::Report::passed_in`]; a CI job of one
//!   mode uses the latter. Static cases count in every mode by their check,
//!   so a mode's gate (the JIT's, for example) must also require at least
//!   one case that executes in that mode ([`report::CaseEntry::executes`]).
//!   The release (T-RL-01) reads the report and its rules without cases.
//! * The M1 gate's static pass rate, and whoever judges a driver that can
//!   only check, read [`report::Report::static_cases`] and the per-section
//!   [`report::SectionEntry::static_cases`].
//!
//! # Decisions, and the alternatives rejected
//!
//! * **Explicit trait methods with provided "unsupported" bodies**, rather
//!   than one `execute(Operation) -> Observation` entry point. The explicit
//!   methods document each obligation where it applies, and a driver grows
//!   method by method while the runner reports what is missing. A single
//!   enum entry point would be extensible too, but would move every type
//!   check of the contract to run time.
//! * **HTTP messages, not wire bytes.** §1.3(2) makes a response
//!   observable down to its bytes, but HTTP/1.1 and HTTP/2 must both be
//!   offered and frame the same response differently. The runner compares the status,
//!   the header fields as a multiset (names without case; the order of
//!   fields is not asserted, the interim reading of SF-13) without the
//!   implementation-defined and framing fields, and the body after removal
//!   of any content coding, byte for byte. Comparing wire bytes would make
//!   every case depend on one HTTP version and on compression. `Alt-Svc` is
//!   never compared either: it advertises the versions offered, which are
//!   implementation-defined beyond the two required.
//! * **WebSocket messages, not frames**, for the same reason: §1.3(2)
//!   extends the same to WebSocket frames, but fragmentation, masking and
//!   per-message compression belong to the transport. A socket is
//!   compared by its messages, in order, and its close. (An SF candidate,
//!   with the HTTP reading.)
//! * **Warnings as an inclusion.** `warnings` lists rules that must warn;
//!   other warnings may appear. §1.3(1) makes acceptance and the set of
//!   rejecting rules observable, not warnings, and §33.4(1) lets a release
//!   add warnings; an exact set would fail a conforming implementation that
//!   adds one, and would force a case about one required warning (such as
//!   R-4.4-1 or R-19.4-4) to list every other. (An SF candidate: whether a
//!   required warning is observable at all.)
//! * **Static cases decided by their check in every mode.** A reject case
//!   or an accept case without tests names no mode, and one front end
//!   decides it identically in every mode (§29.1). Its outcome in each
//!   requested mode is its check's, whatever modes the driver offers, so an
//!   honest driver that can only check (obligation 5 of [`case::driver`])
//!   passes those cases, and the report counts them apart.
//!   The level-4 rule "a case that names a mode the implementation does not
//!   offer is mode unavailable" applies to the cases that execute, the only
//!   ones that can name a mode.
//! * **Every observation in the transcript, in order.** Every field of
//!   every observation a driver returns is written, whole (a body, a
//!   message, a chunk run, an output, the head of an opened stream or
//!   socket); only the text shown to a reader is cut, around the first
//!   difference. Within a step, responses, heads and journal entries are
//!   written in the order of their positions, without the positions'
//!   values, so a mode that commits after the response where another
//!   commits before it diverges (§12.5, §1.3(7)); a concurrent step's lines
//!   are sorted, its interleaving being unspecified. Left out, each because
//!   §1.3 leaves it to the implementation or the transport: the header
//!   fields never compared, a startup failure's message, the reason of a
//!   test failure the test machinery describes, and the boundaries between
//!   a stream's chunks; and table contents are observed only where a step
//!   asserts them (`expect_table`), not after every commit. Where §1.3
//!   leaves an interleaving within one driver call unspecified (several due
//!   runs), driver obligation 3 makes the implementation serialise it the
//!   same way in every mode; sorting such
//!   lines instead was rejected, as it would also discard the orders §1.3(7)
//!   does define (a run's commit and the event it stores).
//! * **WebSocket handshakes by what the program decides.** The handshake's
//!   transport fields (`Upgrade`, `Connection`, `Sec-WebSocket-Accept`,
//!   `-Extensions`, `-Version`) exist only in its HTTP/1.1 form or describe
//!   the frames, so they are never compared, as framing fields are not; a
//!   socket's status is reported as 101 over either version.
//! * **A capture is bound once its expectation has matched**: later steps,
//!   and the later entries of a list matched in order, may use it; the rest
//!   of the expectation that captures it may not (the loader refuses a
//!   header captured and used in the body of the same response). One rule in
//!   loader and runner means no case can load and then fail for a reason of
//!   the format, and a template naming an unbound variable at run time is a
//!   defect of this crate, reported as such. Threading captures through the
//!   parts of one expectation (headers, then body) was the alternative; it
//!   would let a case assert that a `Location` field and the body name the
//!   same id, and is purely additive (every case valid today stays
//!   valid), so the stricter rule comes first.
//! * **Byte templates, not structural JSON comparison.** Expected bodies are
//!   bytes with holes (`{{*}}`, `{{?name}}`) for the values §1.3 leaves open
//!   (request ids, ETags, generated keys). Comparing parsed JSON would lose
//!   member order and white space, which §24.3 fixes and §1.3 makes
//!   observable.
//! * **Explicit captures, not a cookie jar.** A script names every value it
//!   carries from one response to the next request (`{{?session}}` then
//!   `{{session}}`), so a case reads as the exchange it asserts.
//! * **No call-based expected output for accept cases.** The
//!   specification gives a program no output channel other than responses
//!   and the other observables of §1.3, so an accept case asserts its tests'
//!   outcomes, and functions are exercised through vectors whose outputs are
//!   defined as the bodies a route would send (§13.1).
//! * **Controlled jobs, not background workers.** Job runs, handlers and
//!   schedules run only at a script's `run_jobs` step, against a clock moved
//!   only by `advance_ms` (§22.3(7) allows a run to start at any time after
//!   it is due), so scripts about stored work are deterministic.
//! * **A fixed `package/` directory**, rather than the case directory as the
//!   package root, so expectation files and lane-specific files can never
//!   become part of the program.
//! * **Unordered journal expectations by default**, with `ordered = true`
//!   and `expect_order` for the orderings §1.3(7) guarantees, so a case does
//!   not assert an order the specification leaves unspecified. Every field
//!   of an expected entry is optional, so a case asserts only what its rule
//!   is about (`{ label = "c" }` places a commit of any tables).
//! * **Captures and labels only on determined entries.** In a list of two or
//!   more entries matched in any order, which observation an entry takes is
//!   the matcher's choice; a capture would take its value, and a label its
//!   position, from that choice, so the loader refuses both there (a list of
//!   one entry, or `ordered = true`, determines the entry). Among header
//!   fields, where a capture is useful (`set-cookie`), the matcher searches
//!   every placement of the capturing templates that lets the rest match,
//!   and fails as ambiguous if two placements give different values.
//!   Choosing the placement that satisfies a later `expect_order` was
//!   rejected: a verdict would then depend on steps after the one that
//!   matched.
//! * **Ids relative to the suite's root.** A case's id is its path under
//!   `conformance/` also when only part of the suite is loaded
//!   ([`case::Suite::load_part`]), since the seed comes from the id.
//! * **Exhaustive driver output, non-exhaustive driver input.** The types a
//!   driver builds ([`case::HttpResponse`], [`case::Occurrence`], …) are
//!   exhaustive so the adapter and test doubles can build them; the types
//!   the runner builds ([`case::HttpRequest`], [`case::Setup`],
//!   [`case::Call`], …) and [`case::Outcome`] are not, so a client address
//!   and scheme (§25.2 trusted proxies), HTTP/3, or a new outcome may
//!   follow and leave every driver compiling. The adapter lives in this
//!   crate, where `#[non_exhaustive]` restricts nothing, so a field added
//!   later to an output type breaks only the test doubles of this crate's
//!   tests.
//!   What §26.13 already defines is there now: [`case::Mail`] carries the
//!   sender and `reply_to`.
//! * **Symbolic links refused**, anywhere in a case and where cases are
//!   searched for, rather than followed or skipped: a followed link makes a
//!   case depend on the machine, and a skipped one silently drops cases.
//! * **Transcripts compared across modes.** Besides its expectations, every
//!   passing run of a case records its observations; different modes of one
//!   case must record the same ones (plan ch. 5). The driver seeds its
//!   random source and key generation from [`case::Setup::seed`] to make
//!   this possible.
//!
//! # The script kind against the applications of Part VI
//!
//! The plan names the script kind as the risk of this task and asks for it
//! to be reviewed against each of Part VI's three applications. For each, the
//! observables its tests need and how a case expresses them:
//!
//! * **Tracker (§30).** Sessions and the origin check: capture the session
//!   cookie with `headers_include` and `{{?sid}}`, send it as a `cookie`
//!   header, send `origin` on unsafe requests. Form posts and redirects:
//!   `body = { form = … }`, `status = 303` with a `location` field. HTML
//!   pages: `html_file`, compared in full whatever their length. Mail
//!   queued by an event handler: `run_jobs`, then `expect_events` and
//!   `expect_mail`. The weekly schedule and the digest jobs with their
//!   arguments: `advance_ms`, `run_jobs`, `expect_jobs` with `args`.
//!   Rate limits and page positions: the controlled clock (driver
//!   obligation 2) and holes. Its own tests: an accept case with `tests`,
//!   `needs = ["database"]` and `setup.env`.
//! * **Desk (§31).** A concurrent claim: `concurrent`, `expect_any_order`,
//!   and `refuse_commits` to force the retry. Sockets: `connect`, `send`,
//!   `expect_messages`, `expect_same_messages`, guards re-evaluated per
//!   message. The event stream: `open`, with the deferred parts as the
//!   whole body. A signed link captured from JSON and connected to. CORS:
//!   `origin` and `OPTIONS`. Sockets closed after a logout everywhere:
//!   `advance_ms`, then `expect_messages` with `closed`. Deferred: topics
//!   across instances,
//!   since a case runs one instance.
//! * **Checkout (§32).** Outbound calls with idempotency keys: capture the
//!   key in `expect_outbound` `headers_include` and require it again on the
//!   retry; stubs answering 402 or failing with `failure = "timeout"`, a
//!   given number of `times`; retries
//!   and backoff via `advance_ms` and `run_jobs`; the cancel link captured
//!   from a mail body; `Idempotency-Key` replay; the last-item race with
//!   `concurrent` and `refuse_commits`.
//!
//! Not expressible yet, each an additive extension later (a new step key or
//! a provided [`case::Instance`] method), recorded here rather than
//! guessed at:
//!
//! * a signed webhook whose body holds a captured value (templates compute
//!   no HMAC; a template function would add it);
//! * a request held open while another arrives (a retried checkout that
//!   arrives while the first attempt is still running is answered with a
//!   conflict, §32.7), and route time-outs (504): both need a request
//!   the driver suspends;
//! * a process stopped between a charge and its recording (crash
//!   injection);
//! * table state after each of several commits within one step (§1.3(3);
//!   tables are observed between steps, and `run_jobs` runs every due run);
//! * the client address and scheme behind trusted proxies (§25.2): a field
//!   of [`case::HttpRequest`], which is non-exhaustive for this reason.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod case;
pub mod driver;
pub mod fuzz;
pub mod http;
pub mod measure;
pub mod modes;
pub mod querydiff;
pub mod release;
pub mod report;

pub use case::{
    Case, Driver, Mode, ModeSet, Need, Outcome, RunOptions, Suite, run_case, run_suite,
};
pub use report::{Report, RuleRegistry};
