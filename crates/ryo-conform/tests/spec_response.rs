//! Response comparison as §1.3 defines observable behaviour.
//!
//! §1.3(2) makes a response observable down to its bytes, apart from what
//! §1.3 leaves to the implementation: the `Server` and `Date` fields, the
//! fields named `x-ryo-*`, and the compression of a body, if any. SF-13
//! (interim): the order of header fields is not asserted.
//! The README ("Requests and responses") adds that HTTP framing fields are
//! never compared, header names compare without case and fields as a
//! multiset, and the body is compared after removal of any content coding,
//! byte for byte. §29.8(3) and the README ("Determinism"): the modes of one
//! case must observe the same; only the fields never compared may differ.

mod support;

use ryo_conform::case::Mode;
use support::{App, Ctx, Reply, Stub, details, outcomes, run_toml};

const HEAD: &str = "kind = \"script\"\nrules = [\"R-1.3-2\"]\n";

fn one_request(expect: &str) -> String {
    format!("{HEAD}\n[[step]]\nrequest = {{ target = \"/r\" }}\nexpect = {{ {expect} }}\n")
}

/// Whether the case passes in every mode when `/r` answers `status`,
/// `headers`, `body`.
fn judge(status: u16, headers: &[(&str, &str)], body: &[u8], expect: &str) -> (bool, String) {
    let app = App::default().fixed("GET", "/r", Reply::new(status, headers, body));
    let r = run_toml(&one_request(expect), &[], &Stub::with_app(app));
    (r.passed(), details(&r))
}

const CT: (&str, &str) = ("content-type", "text/plain");

#[test]
fn implementation_defined_and_framing_parts_are_ignored() {
    let exact =
        "status = 200, headers = [[\"content-type\", \"text/plain\"]], body = { text = \"hello\" }";
    type Row<'a> = (&'a str, Vec<(&'a str, &'a str)>, &'a [u8], &'a str);
    let rows: Vec<Row> = vec![
        ("Server, Date and x-ryo-*", vec![CT, ("server", "ryo/1.0"), ("date", "Sun, 01 Mar 2026 09:00:00 GMT"), ("x-ryo-request-id", "abc")], b"hello", exact),
        ("in any letter case", vec![("SERVER", "x"), CT, ("Date", "y"), ("X-Ryo-Trace", "z"), ("X-RYO-WORKER", "3")], b"hello", exact),
        (
            "framing fields",
            vec![("Content-Length", "5"), CT, ("transfer-encoding", "chunked"), ("Connection", "keep-alive"), ("keep-alive", "timeout=5"), ("content-encoding", "gzip")],
            b"hello",
            exact,
        ),
        ("Vary that is only Accept-Encoding", vec![CT, ("vary", "Accept-Encoding")], b"hello", exact),
        (
            "the Accept-Encoding member of Vary",
            vec![CT, ("Vary", "Accept-Encoding, Cookie")],
            b"hello",
            "status = 200, headers = [[\"content-type\", \"text/plain\"], [\"vary\", \"Cookie\"]], body = { text = \"hello\" }",
        ),
        (
            "header order (SF-13)",
            vec![("cache-control", "no-store"), CT],
            b"hello",
            "headers = [[\"content-type\", \"text/plain\"], [\"cache-control\", \"no-store\"]]",
        ),
        ("header names without case", vec![("Content-Type", "text/plain")], b"hello", exact),
        (
            "a request id in a problem document",
            vec![("content-type", "application/problem+json")],
            b"{\"type\":\"urn:ryo:error:not_found\",\"status\":404,\"instance\":\"urn:ryo:request:01HZX3\"}",
            "body = { json = '{\"type\":\"urn:ryo:error:not_found\",\"status\":404,\"instance\":\"urn:ryo:request:{{*}}\"}' }",
        ),
        (
            "ETag text",
            vec![CT, ("etag", "\"5f3a-1\"")],
            b"hello",
            "headers_include = [[\"etag\", \"\\\"{{*}}\\\"\"]]",
        ),
        (
            "a field not listed by headers_include",
            vec![CT, ("cache-control", "no-store")],
            b"hello",
            "headers_include = [[\"content-type\", \"text/plain\"]]",
        ),
        ("what is left out is not compared", vec![("cache-control", "x")], b"anything", "status = 200"),
    ];
    let mut bad = Vec::new();
    for (name, headers, body, expect) in rows {
        let (pass, d) = judge(200, &headers, body, expect);
        if !pass {
            bad.push(format!("{name}: must pass: {d}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n\n"));
}

#[test]
fn every_observable_part_is_compared() {
    let exact =
        "status = 200, headers = [[\"content-type\", \"text/plain\"]], body = { text = \"hello\" }";
    type Row<'a> = (&'a str, u16, Vec<(&'a str, &'a str)>, &'a [u8], &'a str);
    let rows: Vec<Row> = vec![
        ("the status", 201, vec![CT], b"hello", exact),
        (
            "a header value",
            200,
            vec![("content-type", "text/html")],
            b"hello",
            exact,
        ),
        (
            "the letter case of a header value",
            200,
            vec![("content-type", "Text/Plain")],
            b"hello",
            exact,
        ),
        (
            "an extra observable header",
            200,
            vec![CT, ("cache-control", "no-store")],
            b"hello",
            exact,
        ),
        (
            "a field one time too many",
            200,
            vec![CT, CT],
            b"hello",
            exact,
        ),
        (
            "two set-cookie fields against one",
            200,
            vec![("set-cookie", "a=1"), ("set-cookie", "a=1")],
            b"",
            "headers = [[\"set-cookie\", \"a=1\"]]",
        ),
        (
            "a header expected but missing",
            200,
            vec![],
            b"hello",
            exact,
        ),
        (
            "headers_include missing",
            200,
            vec![CT],
            b"hello",
            "headers_include = [[\"cache-control\", \"no-store\"]]",
        ),
        (
            "headers_absent present",
            200,
            vec![CT, ("set-cookie", "s=1")],
            b"hello",
            "headers_absent = [\"set-cookie\"]",
        ),
        (
            "headers_absent present, other case",
            200,
            vec![CT, ("Set-Cookie", "s=1")],
            b"hello",
            "headers_absent = [\"set-cookie\"]",
        ),
        (
            "a name only resembling x-ryo-",
            200,
            vec![CT, ("x-ryocket", "1")],
            b"hello",
            exact,
        ),
        (
            "x-request-id is not x-ryo-",
            200,
            vec![CT, ("x-request-id", "1")],
            b"hello",
            exact,
        ),
        (
            "another member of Vary",
            200,
            vec![CT, ("vary", "Cookie")],
            b"hello",
            exact,
        ),
        ("one body byte", 200, vec![CT], b"hellp", exact),
        ("a body one byte longer", 200, vec![CT], b"hello\n", exact),
        (
            "JSON member order",
            200,
            vec![],
            b"{\"b\":2,\"a\":1}",
            "body = { json = '{\"a\":1,\"b\":2}' }",
        ),
        (
            "JSON white space",
            200,
            vec![],
            b"{\"a\": 1}",
            "body = { json = '{\"a\":1}' }",
        ),
        (
            "bytes of a binary body",
            200,
            vec![],
            b"\x00\x01",
            "body = { hex = \"00 02\" }",
        ),
    ];
    let mut bad = Vec::new();
    for (name, status, headers, body, expect) in rows {
        let (pass, d) = judge(status, &headers, body, expect);
        if pass {
            bad.push(format!("{name}: must fail: {d}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n\n"));
}

// ───────────────────────────── modes ─────────────────────────────

/// `/r` answers by mode; the case expects only status 200 and a
/// `content-type` (the rest is observed, not asserted).
fn modes_answering(
    by_mode: impl Fn(Mode) -> Reply + Send + Sync + 'static,
) -> (bool, String, bool) {
    let app = App::default().route("GET", "/r", move |_, cx: &mut Ctx| by_mode(cx.mode));
    let r = run_toml(
        &one_request("status = 200, headers_include = [[\"content-type\", \"text/plain\"]]"),
        &[],
        &Stub::with_app(app),
    );
    let all_pass = r.modes.iter().all(|m| m.outcome.is_pass());
    (
        r.passed(),
        format!("{:?}\n{}", outcomes(&r), details(&r)),
        all_pass && r.divergence.is_some(),
    )
}

#[test]
fn modes_may_differ_only_in_what_is_never_compared() {
    let (pass, d, _) = modes_answering(|m| {
        let n = m.name();
        let mut r = Reply::new(200, &[CT], b"same");
        r.headers.push(("server".into(), format!("ryo-{n}")));
        r.headers.push(("date".into(), format!("date in {n}")));
        r.headers.push(("x-ryo-mode".into(), n.into()));
        if m == Mode::Jit {
            r.headers.push(("content-length".into(), "4".into()));
        } else {
            r.headers
                .push(("transfer-encoding".into(), "chunked".into()));
        }
        r
    });
    assert!(
        pass,
        "implementation-defined and framing fields may differ: {d}"
    );

    let (pass, d, _) = modes_answering(|m| {
        if m == Mode::Built {
            Reply::new(200, &[("etag", "\"1\""), CT], b"same")
        } else {
            Reply::new(200, &[CT, ("etag", "\"1\"")], b"same")
        }
    });
    assert!(pass, "header order may differ (SF-13): {d}");
}

#[test]
fn modes_that_observe_differently_diverge_even_when_each_meets_the_expectations() {
    type ByMode = Box<dyn Fn(Mode) -> Reply + Send + Sync>;
    let rows: Vec<(&str, ByMode)> = vec![
        (
            "a body not asserted",
            Box::new(|m| Reply::new(200, &[CT], if m == Mode::Jit { b"2" } else { b"1" })),
        ),
        (
            "a header not asserted",
            Box::new(|m| {
                if m == Mode::VmShadow {
                    Reply::new(200, &[CT, ("cache-control", "no-store")], b"x")
                } else {
                    Reply::new(200, &[CT], b"x")
                }
            }),
        ),
        (
            "an ETag value",
            Box::new(|m| {
                Reply::new(
                    200,
                    &[
                        CT,
                        ("etag", if m == Mode::Built { "\"b\"" } else { "\"a\"" }),
                    ],
                    b"x",
                )
            }),
        ),
    ];
    let mut bad = Vec::new();
    for (name, by_mode) in rows {
        let (pass, d, diverged) = modes_answering(by_mode);
        if pass || !diverged {
            bad.push(format!("{name}: must fail as a divergence: {d}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n\n"));
}
