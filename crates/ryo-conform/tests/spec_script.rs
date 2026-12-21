//! Request scripts: steps run in order, values carried by captures, and the
//! order of responses and recorded occurrences (§1.3(7)).
//!
//! Written from the README ("script", "Script steps", "The journal",
//! "Labels and order", "Determinism") and §1.3: the order of observable
//! things is observable where the specification defines one, and a case
//! must not assert an order where it defines none.

mod support;

use ryo_conform::case::{CallOutcome, Instant, Mail, Occurrence, Output, Row, StartError};
use support::{
    App, Ctx, Reply, Stub, all_modes, commit, details, event, mismatches, outcomes, run_toml,
};

const HEAD: &str = "kind = \"script\"\nrules = [\"R-1.3-7\"]\n";

fn script(steps: &str) -> String {
    format!("{HEAD}{steps}")
}

fn ok(body: &str) -> Reply {
    Reply::new(200, &[("content-type", "text/plain")], body.as_bytes())
}

/// Runs `steps` against `app` and returns whether every mode passed, with
/// the details.
fn passes(app: App, steps: &str) -> (bool, String) {
    let stub = Stub::with_app(app);
    let r = run_toml(&script(steps), &[], &stub);
    (
        r.passed() && outcomes(&r) == all_modes("passed"),
        details(&r),
    )
}

#[test]
fn steps_run_in_the_order_written_and_values_flow_through_captures() {
    let app = App::default()
        .fixed(
            "POST",
            "/notes",
            Reply::new(201, &[], b"{\"id\":\"n-42\",\"title\":\"Hi\"}"),
        )
        .fixed("GET", "/notes/n-42", ok("found"))
        .fixed("PUT", "/notes/n-42?v=n-42", ok("updated"));
    let stub = Stub::with_app(app);
    let steps = r#"
[[step]]
request = { method = "POST", target = "/notes", body = { json = '{"title":"Hi"}' } }
expect = { status = 201, body = { json = '{"id":"{{?id}}","title":"Hi"}' } }

[[step]]
request = { target = "/notes/{{id}}", headers = [["x-note", "{{id}}"]] }
expect = { status = 200, body = { text = "found" } }

[[step]]
request = { method = "PUT", target = "/notes/{{id}}?v={{id}}", body = { text = "id={{id}}" } }
expect = { status = 200, body = { text = "updated" } }
"#;
    let r = run_toml(&script(steps), &[], &stub);
    assert_eq!(outcomes(&r), all_modes("passed"), "{}", details(&r));
    let requests = stub.logged_with("request ");
    assert_eq!(
        requests.len(),
        12,
        "three requests in each of four modes: {requests:?}"
    );
    for mode_requests in requests.chunks(3) {
        assert!(
            mode_requests[0].starts_with("request POST /notes "),
            "{mode_requests:?}"
        );
        assert!(
            mode_requests[1].starts_with("request GET /notes/n-42 ")
                && mode_requests[1].contains("(\"x-note\", \"n-42\")"),
            "the captured value is sent: {mode_requests:?}"
        );
        assert!(
            mode_requests[2].starts_with("request PUT /notes/n-42?v=n-42 ")
                && mode_requests[2].ends_with("body=id=n-42"),
            "{mode_requests:?}"
        );
    }
}

#[test]
fn a_json_or_form_body_gets_a_content_type_unless_the_request_gives_one() {
    let app = App::default()
        .fixed("POST", "/j", ok(""))
        .fixed("POST", "/f", ok(""))
        .fixed("POST", "/own", ok(""));
    let stub = Stub::with_app(app);
    let steps = r#"
[[step]]
request = { method = "POST", target = "/j", body = { json = '{"a":1}' } }

[[step]]
request = { method = "POST", target = "/f", body = { form = [["q", "a b"], ["r", "&="]] } }

[[step]]
request = { method = "POST", target = "/own", headers = [["content-type", "application/vnd.x+json"]], body = { json = '{}' } }
"#;
    let r = run_toml_vm(&script(steps), &stub);
    assert!(r.passed(), "{}", details(&r));
    let log = stub.logged_with("request ");
    assert!(
        log[0].to_lowercase().contains("content-type") && log[0].contains("application/json"),
        "{log:?}"
    );
    assert!(
        log[0].ends_with("body={\"a\":1}"),
        "JSON is sent as written: {log:?}"
    );
    assert!(
        log[1].contains("application/x-www-form-urlencoded")
            && log[1].ends_with("body=q=a+b&r=%26%3D"),
        "a form is urlencoded: {log:?}"
    );
    assert!(
        log[2].contains("application/vnd.x+json")
            && log[2].to_lowercase().matches("content-type").count() == 1,
        "the request's own content-type is kept, not doubled: {log:?}"
    );
}

fn run_toml_vm(toml: &str, stub: &Stub) -> ryo_conform::case::CaseResult {
    support::run_toml_in(
        toml,
        &[],
        stub,
        ryo_conform::case::ModeSet::of(&[ryo_conform::case::Mode::Vm]),
    )
}

#[test]
fn the_first_step_that_does_not_hold_ends_the_run() {
    let app = App::default()
        .fixed("GET", "/1", Reply::new(500, &[], b""))
        .fixed("GET", "/2", ok(""));
    let stub = Stub::with_app(app);
    let steps = r#"
[[step]]
request = { target = "/1" }
expect = { status = 200 }

[[step]]
request = { target = "/2" }
"#;
    let r = run_toml(&script(steps), &[], &stub);
    assert_eq!(outcomes(&r), all_modes("failed"), "{}", details(&r));
    let m = mismatches(&r.modes[0].outcome);
    assert_eq!(m.len(), 1, "{m:?}");
    assert!(m[0].at.starts_with("step 1"), "{m:?}");
    assert!(
        stub.logged_with("request GET /2").is_empty(),
        "no later step runs: {:?}",
        stub.logged()
    );
}

// ───────────────────────────── order ─────────────────────────────

#[test]
fn the_order_of_two_responses_is_asserted_by_their_labels() {
    let app = || {
        App::default()
            .fixed("GET", "/a", ok("a"))
            .fixed("GET", "/b", ok("b"))
    };
    let two = |order: &str| {
        format!(
            "\n[[step]]\nrequest = {{ target = \"/a\", label = \"a\" }}\n\n[[step]]\nrequest = {{ target = \"/b\", label = \"b\" }}\n\n[[step]]\nexpect_order = {order}\n"
        )
    };
    let (pass, d) = passes(app(), &two("[\"a\", \"b\"]"));
    assert!(pass, "{d}");
    let (pass, d) = passes(app(), &two("[\"b\", \"a\"]"));
    assert!(!pass, "b came after a: {d}");
}

/// A request labelled `created` whose handler commits; then the commit is
/// expected with the label `commit`, then `order`.
fn commit_then(order: &str) -> String {
    format!(
        r#"
[[step]]
request = {{ method = "POST", target = "/notes", label = "created" }}
expect = {{ status = 201 }}

[[step]]
expect_commits = [{{ tables = ["note"], label = "commit" }}]

[[step]]
expect_order = {order}
"#
    )
}

#[test]
fn the_order_of_a_commit_and_a_response_is_asserted_across_kinds() {
    // The transaction commits, then the response starts.
    let before = App::default().route("POST", "/notes", |_, cx: &mut Ctx| {
        cx.record(commit(&["note"]));
        Reply::new(201, &[], b"")
    });
    let (pass, d) = passes(before.clone(), &commit_then("[\"commit\", \"created\"]"));
    assert!(pass, "{d}");
    let (pass, d) = passes(before, &commit_then("[\"created\", \"commit\"]"));
    assert!(!pass, "the commit came first: {d}");

    // The response starts, then the transaction commits.
    let after = App::default().route("POST", "/notes", |_, _| Reply {
        after: vec![commit(&["note"])],
        ..Reply::new(201, &[], b"")
    });
    let (pass, d) = passes(after.clone(), &commit_then("[\"commit\", \"created\"]"));
    assert!(!pass, "the response came first: {d}");
    let (pass, d) = passes(after, &commit_then("[\"created\", \"commit\"]"));
    assert!(pass, "{d}");
}

#[test]
fn order_is_judged_by_positions_alone() {
    // The same content each time; only the positions differ.
    let at = |commit_seq: u64, response_seq: u64| {
        App::default().route("POST", "/notes", move |_, cx: &mut Ctx| {
            cx.record_at(commit_seq, commit(&["note"]));
            Reply {
                seq: Some(response_seq),
                ..Reply::new(201, &[], b"")
            }
        })
    };
    let steps = commit_then("[\"commit\", \"created\"]");
    let (pass, d) = passes(at(3, 5), &steps);
    assert!(pass, "commit at 3, response at 5: {d}");
    let (pass, d) = passes(at(5, 3), &steps);
    assert!(!pass, "commit at 5, response at 3: {d}");
    let (pass, d) = passes(at(4, 4), &steps);
    assert!(!pass, "positions must strictly increase: {d}");
}

#[test]
fn a_labelled_journal_entry_orders_against_a_later_response() {
    let app = App::default()
        .route("POST", "/pay", |_, cx: &mut Ctx| {
            cx.record(event("OrderPaid", "{\"order\":1}"));
            ok("")
        })
        .fixed("GET", "/receipt", ok("r"));
    let steps = r#"
[[step]]
request = { method = "POST", target = "/pay" }

[[step]]
request = { target = "/receipt", label = "receipt" }

[[step]]
expect_events = [{ event = "OrderPaid", value = '{"order":1}', label = "paid" }]

[[step]]
expect_order = ["paid", "receipt"]
"#;
    let (pass, d) = passes(app, steps);
    assert!(pass, "{d}");
}

#[test]
fn journal_entries_match_in_any_order_unless_the_step_says_ordered() {
    let app = || {
        App::default().route("POST", "/go", |_, cx: &mut Ctx| {
            cx.record(event("B", "{}"));
            cx.record(event("A", "{}"));
            ok("")
        })
    };
    let steps = |list: &str, ordered: bool| {
        format!(
            "\n[[step]]\nrequest = {{ method = \"POST\", target = \"/go\" }}\n\n[[step]]\nexpect_events = {list}\n{}",
            if ordered { "ordered = true\n" } else { "" }
        )
    };
    let ab = "[{ event = \"A\" }, { event = \"B\" }]";
    let ba = "[{ event = \"B\" }, { event = \"A\" }]";
    assert!(passes(app(), &steps(ab, false)).0, "unordered by default");
    let (pass, d) = passes(app(), &steps(ab, true));
    assert!(!pass, "ordered: B was stored first: {d}");
    assert!(passes(app(), &steps(ba, true)).0);
}

#[test]
fn an_expectation_takes_every_entry_of_its_kind_since_the_previous_one() {
    let app = || {
        App::default()
            .route("POST", "/one", |_, cx: &mut Ctx| {
                cx.record(commit(&["note"]));
                ok("")
            })
            .route("POST", "/two", |_, cx: &mut Ctx| {
                cx.record(commit(&["note"]));
                cx.record(commit(&["audit", "note"]));
                ok("")
            })
            .fixed("GET", "/none", ok(""))
    };
    let req =
        |t: &str| format!("\n[[step]]\nrequest = {{ method = \"POST\", target = \"{t}\" }}\n");
    let commits = |n: &str| format!("\n[[step]]\nexpect_commits = {n}\n");
    let one = "[{ tables = [\"note\"] }]";
    let two = "[{ tables = [\"note\"] }, { tables = [\"audit\", \"note\"] }]";

    let rows: Vec<(&str, String, bool)> = vec![
        (
            "exactly one",
            format!("{}{}", req("/one"), commits(one)),
            true,
        ),
        (
            "since the previous expect_commits",
            format!(
                "{}{}{}{}",
                req("/one"),
                commits(one),
                req("/two"),
                commits(two)
            ),
            true,
        ),
        (
            "two when there was one",
            format!("{}{}", req("/one"), commits(two)),
            false,
        ),
        (
            "one when there were two",
            format!("{}{}", req("/two"), commits(one)),
            false,
        ),
        (
            "one when there were none",
            format!(
                "\n[[step]]\nrequest = {{ target = \"/none\" }}\n{}",
                commits(one)
            ),
            false,
        ),
        (
            "none when there was one",
            format!("{}{}", req("/one"), commits("[]")),
            false,
        ),
        (
            "a kind no step expects is not constrained",
            req("/two"),
            true,
        ),
        (
            "the tables differ",
            format!("{}{}", req("/one"), commits("[{ tables = [\"audit\"] }]")),
            false,
        ),
    ];
    let mut bad = Vec::new();
    for (name, steps, want) in rows {
        let (pass, d) = passes(app(), &steps);
        if pass != want {
            bad.push(format!("{name}: expected pass={want}: {d}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// "A field left out is not compared." (README, "The journal"). A commit's
/// only field is `tables`, so `{}` expects one commit of any tables.
#[test]
fn a_journal_field_left_out_is_not_compared() {
    let app = || {
        App::default().route("POST", "/go", |_, cx: &mut Ctx| {
            cx.record(commit(&["audit", "note"]));
            cx.record(event("NoteCreated", "{\"id\":9}"));
            cx.record(Occurrence::Job {
                name: "j".into(),
                args: "{\"n\":1}".into(),
                at: cx.clock,
            });
            ok("")
        })
    };
    let go = "\n[[step]]\nrequest = { method = \"POST\", target = \"/go\" }\n";
    let rows: Vec<(&str, &str)> = vec![
        (
            "an event's value",
            "\n[[step]]\nexpect_events = [{ event = \"NoteCreated\" }]\n",
        ),
        (
            "a job's arguments and time",
            "\n[[step]]\nexpect_jobs = [{ job = \"j\" }]\n",
        ),
        ("a commit's tables", "\n[[step]]\nexpect_commits = [{}]\n"),
    ];
    let mut bad = Vec::new();
    for (name, step) in rows {
        let toml = format!("{HEAD}{go}{step}");
        match support::load_one(&toml, &[]) {
            Err(e) => bad.push(format!("{name} left out: refused: {}", e.message)),
            Ok(case) => {
                let stub = Stub::with_app(app());
                let r = ryo_conform::case::run_case(&case, &stub, ryo_conform::case::ModeSet::ALL);
                if !r.passed() {
                    bad.push(format!("{name} left out: {}", details(&r)));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn expect_mail_empty_asserts_that_nothing_was_sent() {
    let mail = Occurrence::Mail(Mail {
        from: None,
        to: "a@b.test".into(),
        cc: vec![],
        bcc: vec![],
        reply_to: None,
        subject: "Hi".into(),
        body: "Hello".into(),
        html: false,
    });
    let sending = App::default().route("POST", "/m", move |_, cx: &mut Ctx| {
        cx.record(mail.clone());
        ok("")
    });
    let steps = |list: &str| {
        format!(
            "\n[[step]]\nrequest = {{ method = \"POST\", target = \"/m\" }}\n\n[[step]]\nexpect_mail = {list}\n"
        )
    };
    let (pass, d) = passes(sending.clone(), &steps("[]"));
    assert!(!pass, "a message was sent: {d}");
    let (pass, d) = passes(
        sending,
        &steps("[{ to = \"a@b.test\", subject = \"H{{*}}\", body = \"Hello\" }]"),
    );
    assert!(pass, "{d}");
    let silent = App::default().fixed("POST", "/m", ok(""));
    assert!(passes(silent, &steps("[]")).0);
}

#[test]
fn concurrent_responses_match_their_expectations_in_some_order() {
    let app = || {
        App::default()
            .fixed("GET", "/a", ok("A"))
            .fixed("GET", "/b", Reply::new(404, &[], b"B"))
    };
    let steps = |exp: &str| {
        format!(
            "\n[[step]]\nconcurrent = [{{ target = \"/a\" }}, {{ target = \"/b\" }}]\nexpect_any_order = {exp}\n"
        )
    };
    let stub = Stub::with_app(app());
    let r = run_toml(
        &script(&steps(
            "[{ status = 404, body = { text = \"B\" } }, { status = 200, body = { text = \"A\" } }]",
        )),
        &[],
        &stub,
    );
    assert!(r.passed(), "{}", details(&r));
    assert_eq!(
        stub.logged_with("request_all").len(),
        4,
        "sent at once, in each mode: {:?}",
        stub.logged()
    );
    let (pass, d) = passes(app(), &steps("[{ status = 200 }, { status = 200 }]"));
    assert!(!pass, "only one answered 200: {d}");
}

#[test]
fn clock_and_jobs_steps_reach_the_driver_in_order_and_their_effects_are_seen() {
    let app = App::default()
        .route("POST", "/order", |_, cx: &mut Ctx| {
            let at = cx.clock.offset_by(60_000_000).expect("in range");
            cx.record(Occurrence::Job {
                name: "send_receipt".into(),
                args: "{\"order\":7}".into(),
                at,
            });
            ok("")
        })
        .on_run_jobs(|cx: &mut Ctx| {
            cx.record(commit(&["receipt"]));
        });
    let stub = Stub::with_app(app);
    let steps = r#"
[setup]
clock = 2026-03-01T09:00:00Z

[[step]]
request = { method = "POST", target = "/order" }

[[step]]
expect_jobs = [{ job = "send_receipt", args = '{"order":7}', at = 2026-03-01T09:01:00Z }]

[[step]]
advance_ms = 60000

[[step]]
run_jobs = true

[[step]]
refuse_commits = 2

[[step]]
expect_commits = [{ tables = ["receipt"] }]
"#;
    let r = run_toml(&script(steps), &[], &stub);
    assert_eq!(outcomes(&r), all_modes("passed"), "{}", details(&r));
    let ops: Vec<String> = stub
        .logged()
        .into_iter()
        .filter(|l| !l.starts_with("check"))
        .take(5)
        .collect();
    assert!(ops[0].starts_with("start vm "), "{ops:?}");
    assert!(ops[1].starts_with("request POST /order"), "{ops:?}");
    assert_eq!(
        ops[2..],
        ["advance 60000ms", "run_jobs", "refuse_commits 2"],
        "{ops:?}"
    );

    // A different due time fails.
    let wrong = steps.replace("09:01:00Z", "09:02:00Z");
    let r = run_toml(
        &script(&wrong),
        &[],
        &Stub::with_app(stub.app.clone().expect("app")),
    );
    assert!(!r.passed(), "{}", details(&r));
}

#[test]
fn every_execution_gets_the_case_setup_and_one_seed_for_all_modes() {
    let stub = Stub::with_app(App::default().fixed("GET", "/", ok("")));
    let steps = "\n[setup]\nclock = 2026-03-01T09:00:00Z\nenv = { API_KEY = \"test-key\" }\n\n[[step]]\nrequest = { target = \"/\" }\n";
    let r = run_toml(&script(steps), &[], &stub);
    assert!(r.passed(), "{}", details(&r));
    let starts = stub.logged_with("start");
    assert_eq!(starts.len(), 4, "{starts:?}");
    let clock = Instant::from_civil(2026, 3, 1, 9, 0, 0, 0)
        .expect("valid")
        .unix_micros();
    let rest = |l: &str| {
        l.split_once(' ')
            .expect("mode")
            .1
            .split_once(' ')
            .expect("rest")
            .1
            .to_owned()
    };
    for l in &starts {
        assert!(l.contains(&format!("clock={clock} ")), "{l}");
        assert!(l.contains("(\"API_KEY\", \"test-key\")"), "{l}");
        assert!(l.contains("db=false"), "{l}");
    }
    let first = rest(&starts[0]);
    assert!(
        starts.iter().all(|l| rest(l) == first),
        "the same setup, seed included, in every mode: {starts:?}"
    );
}

#[test]
fn a_script_call_is_a_committed_turn() {
    let app = App::default().function("count_notes", |_, _| {
        CallOutcome::Returned(Output::Json("1".into()))
    });
    let stub = Stub::with_app(app);
    let steps = "\n[[step]]\ncall = \"count_notes\"\nreturns = { json = \"1\" }\n\n[[step]]\ncall = \"count_notes\"\n";
    let r = run_toml(&script(steps), &[], &stub);
    assert!(r.passed(), "{}", details(&r));
    let calls = stub.logged_with("call ");
    assert_eq!(calls.len(), 8);
    assert!(
        calls.iter().all(|c| c == "call count_notes - commit=true"),
        "{calls:?}"
    );
    let failing = steps.replace("json = \"1\"", "json = \"2\"");
    let r = run_toml(&script(&failing), &[], &stub);
    assert!(!r.passed());
}

#[test]
fn table_rows_match_as_a_multiset_of_the_listed_columns() {
    let row = |id: &str, title: &str, archived: Option<&str>| Row {
        columns: vec![
            ("id".into(), Some(id.into())),
            ("title".into(), Some(title.into())),
            ("archived_at".into(), archived.map(str::to_owned)),
        ],
    };
    let app = || {
        let mut a = App::default();
        a.tables.insert(
            "note".into(),
            vec![
                row("1", "Hi", None),
                row("2", "Yo", Some("2026-03-01 09:00:00+00")),
            ],
        );
        a
    };
    let db = "kind = \"script\"\nrules = [\"R-1.3-3\"]\nneeds = [\"database\"]\n";
    let steps = |rows: &str| {
        format!("{db}\n[[step]]\nexpect_table = {{ table = \"note\", rows = {rows} }}\n")
    };
    let cases: Vec<(&str, &str, bool)> = vec![
        (
            "any order",
            "[{ title = \"Yo\" }, { title = \"Hi\", archived_at = { null = true } }]",
            true,
        ),
        (
            "templates",
            "[{ id = \"{{*}}\", archived_at = \"2026-03-01 {{*}}\" }, { title = \"H{{*}}\" }]",
            true,
        ),
        ("one row fewer", "[{ title = \"Hi\" }]", false),
        (
            "a value differs",
            "[{ title = \"Hi\" }, { title = \"Ya\" }]",
            false,
        ),
        (
            "null expected, value found",
            "[{ title = \"Hi\" }, { archived_at = { null = true } }]",
            false,
        ),
        (
            "the same row twice",
            "[{ title = \"Hi\" }, { title = \"Hi\" }]",
            false,
        ),
    ];
    let mut bad = Vec::new();
    for (name, rows, want) in cases {
        let stub = Stub {
            provides: vec![ryo_conform::case::Need::Database],
            ..Stub::with_app(app())
        };
        let r = run_toml(&steps(rows), &[], &stub);
        if r.passed() != want {
            bad.push(format!("{name}: expected pass={want}: {}", details(&r)));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn a_startup_failure_is_reported_once_per_mode() {
    let stub = Stub {
        start_fails: Some(StartError::Startup {
            message: "no".into(),
        }),
        ..Stub::with_app(App::default())
    };
    let r = run_toml(&script("\n[setup]\nstart_fails = true\n"), &[], &stub);
    assert!(r.passed(), "{}", details(&r));
    assert_eq!(stub.logged_with("start").len(), 4);
}
