//! Vectors: calls of the program's functions with inputs and expected
//! outcomes (§29.8(2) asks for vectors of the codecs and of serialisation,
//! and for rows on which each form of §18.4 gives the same value whether
//! computed by the program or by the database).
//!
//! Written from the README ("vectors"): each call runs as a separate turn
//! whose transaction is rolled back; a returned value is compared as the body a
//! route returning it would send; exactly one outcome; every vector runs
//! even when an earlier one fails.

mod support;

use ryo_conform::case::{CallOutcome, Input, Output};
use support::{App, Stub, all_modes, details, mismatches, outcomes, run_toml};

const HEAD: &str = "kind = \"vectors\"\nrules = [\"R-26.4-T1-8\"]\n";

/// `upper` returns its text input upper-cased as a JSON string, `raw`
/// returns its bytes, `page` returns markup, `nothing` returns nothing,
/// `bad` throws `BadRequest`, `boom` faults `overflow`, `upper2` is
/// `upper` written another way and `lower` is not.
fn app() -> App {
    let text = |c: &ryo_conform::case::Call| match &c.input {
        Some(Input::Text(t)) => t.clone(),
        Some(Input::Bytes(b)) => String::from_utf8_lossy(b).into_owned(),
        None => String::new(),
    };
    App::default()
        .function("upper", move |c, _| {
            CallOutcome::Returned(Output::Json(format!("\"{}\"", text(c).to_uppercase())))
        })
        .function("upper2", move |c, _| {
            CallOutcome::Returned(Output::Json(format!("\"{}\"", text(c).to_uppercase())))
        })
        .function("lower", move |c, _| {
            CallOutcome::Returned(Output::Json(format!("\"{}\"", text(c).to_lowercase())))
        })
        .function("raw", |c, _| match &c.input {
            Some(Input::Bytes(b)) => CallOutcome::Returned(Output::Bytes(b.clone())),
            _ => CallOutcome::Faulted {
                name: "type".into(),
            },
        })
        .function("page", |_, _| {
            CallOutcome::Returned(Output::Html("<p>hi</p>".into()))
        })
        .function("nothing", |_, _| CallOutcome::Returned(Output::Nothing))
        .function("bad", |_, _| CallOutcome::Threw {
            name: "BadRequest".into(),
            encoding:
                "{\"type\":\"urn:ryo:error:bad_request\",\"title\":\"bad request\",\"status\":400}"
                    .into(),
        })
        .function("boom", |_, _| CallOutcome::Faulted {
            name: "overflow".into(),
        })
        .function("billing.total", |_, _| {
            CallOutcome::Returned(Output::Json("12".into()))
        })
}

/// A vector calling `call`, with a name unique in the test binary.
fn vector(call: &str, rest: &str) -> String {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("\n[[vector]]\nname = \"{call} #{n}\"\ncall = \"{call}\"\n{rest}\n")
}

#[test]
fn each_outcome_form_holds_when_the_call_ends_that_way() {
    let files: support::Files = &[
        ("in/word.txt", b"word"),
        ("in/raw.bin", b"\x00\xff"),
        ("expect/up.json", b"\"WORD\""),
        ("expect/p.html", b"<p>hi</p>"),
    ];
    let case = [
        vector("upper", "input = { text = \"abc\" }\nreturns = { json = '\"ABC\"' }"),
        vector("upper", "input = { text_file = \"in/word.txt\" }\nreturns = { json_file = \"expect/up.json\" }"),
        vector("upper", "input = { text = \"abc\" }\nreturns = { json = '\"A{{*}}\"' }"),
        vector("raw", "input = { hex = \"00 ff\" }\nreturns = { hex = \"00ff\" }"),
        vector("raw", "input = { bytes_file = \"in/raw.bin\" }\nreturns = { bytes_file = \"in/raw.bin\" }"),
        vector("page", "returns = { html = \"<p>hi</p>\" }"),
        vector("page", "returns = { html_file = \"expect/p.html\" }"),
        vector("nothing", "returns_nothing = true"),
        vector("bad", "throws = \"BadRequest\""),
        vector(
            "bad",
            "throws = \"BadRequest\"\nerror = { json = '{\"type\":\"urn:ryo:error:bad_request\",\"title\":\"bad request\",\"status\":400}' }",
        ),
        vector("boom", "faults = \"overflow\""),
        vector("upper", "input = { text = \"x y\" }\nagrees_with = \"upper2\""),
        vector("billing.total", "returns = { json = \"12\" }"),
    ]
    .concat();
    let stub = Stub::with_app(app());
    let r = run_toml(&format!("{HEAD}{case}"), files, &stub);
    assert_eq!(outcomes(&r), all_modes("passed"), "{}", details(&r));
}

#[test]
fn each_outcome_form_fails_when_the_call_ends_otherwise() {
    let rows: Vec<(&str, String)> = vec![
        (
            "another JSON value",
            vector(
                "upper",
                "input = { text = \"abc\" }\nreturns = { json = '\"abc\"' }",
            ),
        ),
        (
            "JSON compared as bytes",
            vector("billing.total", "returns = { json = \"12.0\" }"),
        ),
        (
            "a JSON string is not its text",
            vector(
                "upper",
                "input = { text = \"abc\" }\nreturns = { json = \"ABC\" }",
            ),
        ),
        (
            "other bytes",
            vector(
                "raw",
                "input = { hex = \"00 ff\" }\nreturns = { hex = \"00fe\" }",
            ),
        ),
        (
            "other markup",
            vector("page", "returns = { html = \"<p>ho</p>\" }"),
        ),
        (
            "markup is not JSON",
            vector("page", "returns = { json = '\"<p>hi</p>\"' }"),
        ),
        (
            "returns, but expected nothing",
            vector("upper", "input = { text = \"a\" }\nreturns_nothing = true"),
        ),
        (
            "nothing, but expected a value",
            vector("nothing", "returns = { json = \"null\" }"),
        ),
        (
            "returns, but expected to throw",
            vector("upper", "input = { text = \"a\" }\nthrows = \"BadRequest\""),
        ),
        (
            "throws another error",
            vector("bad", "throws = \"NotFound\""),
        ),
        (
            "throws with another encoding",
            vector(
                "bad",
                "throws = \"BadRequest\"\nerror = { json = '{\"type\":\"urn:ryo:error:bad_request\",\"title\":\"Bad request\",\"status\":400}' }",
            ),
        ),
        (
            "throws, but expected a fault",
            vector("bad", "faults = \"BadRequest\""),
        ),
        (
            "faults another way",
            vector("boom", "faults = \"division_by_zero\""),
        ),
        (
            "disagrees",
            vector(
                "upper",
                "input = { text = \"x y\" }\nagrees_with = \"lower\"",
            ),
        ),
        (
            "a function that faults, against one that returns",
            vector("boom", "agrees_with = \"upper\""),
        ),
    ];
    let mut bad = Vec::new();
    for (name, v) in rows {
        let r = run_toml(&format!("{HEAD}{v}"), &[], &Stub::with_app(app()));
        if outcomes(&r) != all_modes("failed") {
            bad.push(format!("{name}: must fail in every mode: {}", details(&r)));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n\n"));
}

#[test]
fn every_vector_runs_even_after_one_fails_and_each_failure_is_reported() {
    let case = format!(
        "{HEAD}\n[vectors]\nsubject = \"upper\"\n\n[[vector]]\nname = \"first fails\"\ninput = {{ text = \"a\" }}\nreturns = {{ json = '\"a\"' }}\n\n[[vector]]\nname = \"second passes\"\ninput = {{ text = \"b\" }}\nreturns = {{ json = '\"B\"' }}\n\n[[vector]]\nname = \"third fails\"\ninput = {{ text = \"c\" }}\nreturns = {{ json = '\"c\"' }}\n"
    );
    let stub = Stub::with_app(app());
    let r = run_toml(&case, &[], &stub);
    assert_eq!(outcomes(&r), all_modes("failed"), "{}", details(&r));
    let m = mismatches(&r.modes[0].outcome);
    assert_eq!(m.len(), 2, "one mismatch per failing vector: {m:?}");
    assert!(m[0].at.contains("first fails"), "{m:?}");
    assert!(m[1].at.contains("third fails"), "{m:?}");
    let calls = stub.logged_with("call ");
    assert_eq!(
        calls.len(),
        12,
        "three calls in each of four modes: {calls:?}"
    );
    assert_eq!(
        calls[..3],
        [
            "call upper text:a commit=false",
            "call upper text:b commit=false",
            "call upper text:c commit=false"
        ],
        "in order, by the subject, each rolled back"
    );
}

#[test]
fn inputs_reach_the_function_as_written() {
    let files: support::Files = &[("in/t.txt", "é\n".as_bytes()), ("in/b.bin", b"\x01\x02")];
    let case = format!(
        "{HEAD}\n[vectors]\nsubject = \"nothing\"\n\n[[vector]]\nname = \"none\"\nreturns_nothing = true\n\n[[vector]]\nname = \"text\"\ninput = {{ text = \"a b\" }}\nreturns_nothing = true\n\n[[vector]]\nname = \"hex\"\ninput = {{ hex = \"de ad\\nbe ef\" }}\nreturns_nothing = true\n\n[[vector]]\nname = \"text file\"\ninput = {{ text_file = \"in/t.txt\" }}\nreturns_nothing = true\n\n[[vector]]\nname = \"bytes file\"\ninput = {{ bytes_file = \"in/b.bin\" }}\nreturns_nothing = true\n"
    );
    let stub = Stub::with_app(app());
    let r = run_toml(&case, files, &stub);
    assert!(r.passed(), "{}", details(&r));
    let calls = stub.logged_with("call ");
    assert_eq!(
        calls[..5],
        [
            "call nothing - commit=false",
            "call nothing text:a b commit=false",
            "call nothing bytes:deadbeef commit=false",
            "call nothing text:é\n commit=false",
            "call nothing bytes:0102 commit=false",
        ]
    );
}
