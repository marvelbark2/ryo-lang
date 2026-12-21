//! Black-box tests of the transport interface `ryo_http::api` (T-HT-01),
//! written by the task's case writer from the specification and the plan,
//! not from the implementation.
//!
//! Each test names the clause it enforces: a rule of the specification
//! (`§12.5(3)`, with its id in `spec/rules.json` where it has one), the plan's
//! task entry for T-HT-01 ("plan T-HT-01"), or the brief given to the case
//! writer ("brief"). Where the specification is silent and a test pins the
//! reading that believes or promises least (common brief, rule 5), the test
//! says so and names the specification-issue candidate it depends on; those
//! tests are kept apart, in `proxy_interim`.
//!
//! Modules, one per expectation of the brief:
//!
//! - `borrowed_head`: header slices are borrowed, never copied, and the head
//!   is checked at step 1 of §12.5.
//! - `body_pull`: a body larger than any buffer is pulled in bounded memory;
//!   declared and actual lengths that disagree are reported; `max_body`
//!   (§12.5(3)).
//! - `response_forms`: every response body form can be expressed and is
//!   delivered; delivery is reported.
//! - `events`: close and shutdown reach the handler.
//! - `limits`: per-connection limits are enforced or reported as documented.
//! - `transport`: a handler served through the in-memory transport: the
//!   stand-in for the done-when condition, step-1 refusals, `HEAD`, requests
//!   not answered.
//! - `proxy_spec`, `proxy_props`, `proxy_interim`: the rules of
//!   `server.trusted_proxies` (§25.2) for `req.ip`, `req.host` and
//!   `req.scheme` (§12.7(4)).

mod body_pull;
mod borrowed_head;
mod events;
mod limits;
mod proxy_interim;
mod proxy_props;
mod proxy_spec;
mod response_forms;
mod support;
mod transport;
