//! How much memory reading takes for each byte of an input that was made to
//! take much. The memory measured is that of a process, so each input is read
//! in one of its own.

#![forbid(unsafe_code)]

mod json_support;

use std::env;
use std::process::Command;

use json_support::*;
use ryo_codec::json::{self, NotJson, Refused};
use ryo_codec::text::Findings;
use ryo_plan::codec::Boundary::{self, Body, Client, Work};

/// How long each input is.
const LEN: usize = 2 << 20;

/// Memory of this process in bytes: the most that it ever had where the system
/// tells it (Linux), or else what it has now.
fn resident() -> usize {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
        let kib: usize = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        return kib << 10;
    }
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .expect("ps runs");
    let kib: usize = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
    kib << 10
}

/// An array of as many of these as there is room for.
fn array(item: &str) -> String {
    text_of(["[", ",", "]"], |_| item.into())
}

/// The same for an object of members that `one` gives.
fn object(one: impl Fn(usize) -> String) -> String {
    text_of(["{", ",", "}"], one)
}

/// As many parts as there is room for, with what comes before, between and
/// after them. This takes no more memory than the text does: what it gave back
/// would hide what reading takes.
fn text_of([open, between, close]: [&str; 3], one: impl Fn(usize) -> String) -> String {
    let mut text = String::with_capacity(LEN);
    text.push_str(open);
    for i in 0.. {
        let part = one(i);
        if text.len() + between.len() + part.len() + close.len() > LEN {
            break;
        }
        if i > 0 {
            text.push_str(between);
        }
        text.push_str(&part);
    }
    text.push_str(close);
    text
}

/// Says to a process that this test began which case is its own.
const CASE: &str = "RYO_JSON_MEMORY_CASE";

/// One input, how it is read, and what may come of that.
struct Case {
    ty: T,
    boundary: Boundary,
    input: String,
    /// Why it is refused, if it is.
    refused: Option<NotJson>,
    /// How many bytes one of its bytes may take.
    most: usize,
}

fn all() -> Vec<fn() -> Case> {
    fn case(ty: T, boundary: Boundary, input: String, most: usize) -> Case {
        let refused = None;
        Case {
            ty,
            boundary,
            input,
            refused,
            most,
        }
    }
    // Down from the last one, so that each name comes before all others.
    fn name(i: usize) -> String {
        format!("{:07}", 9_999_999 - i)
    }
    fn twice(i: usize) -> String {
        format!(r#""{0}":0,"{0}":0"#, name(i))
    }
    fn shapes() -> T {
        list(named("Shape"))
    }
    vec![
        || Case {
            refused: Some(NotJson::TooDeep),
            ..case(T::Json, Body, "[".repeat(LEN), 1)
        },
        // Of the wrong type, and passed over.
        || case(T::Str, Body, array("{}"), 1),
        || case(T::Str, Body, text_of(["\"", "", "\""], |_| r"\n".into()), 2),
        // macOS keeps more of what was given back than Linux does: 7 and 11 for
        // each byte against 5 and 6.
        || case(T::Json, Body, array("{}"), 10),
        || case(T::Json, Body, array(r#"{"b":0,"a":0}"#), 14),
        // Members that nobody knows, and nobody is told of.
        || {
            let unknown = object(|i| format!("\"{}\":0", name(i)));
            case(named("Pair"), Client, unknown, 1)
        },
        || case(list(T::Int), Body, array("0"), 30),
        // A problem for each name.
        || case(named("Pair"), Body, object(twice), 20),
        || case(map(T::Str, T::Int), Body, object(twice), 20),
        // One for each element, up to where the paths are too long.
        || {
            let around = [r#"{"a_long_name_for_a_list":["#, ",", "]}"];
            let input = text_of(around, |_| "0".into());
            Case {
                refused: Some(NotJson::PathsTooLong),
                ..case(map(T::Str, list(T::Str)), Body, input, 32)
            }
        },
        // One for each, and all of them told: at the last also what nobody
        // counts.
        || case(shapes(), Body, array("{}"), 130),
        || case(shapes(), Work, array("{}"), 130),
    ]
}

#[test]
fn a_byte_of_an_input_takes_a_bounded_number_of_bytes() {
    if let Ok(case) = env::var(CASE) {
        let case: usize = case.parse().unwrap();
        return measure(all()[case]());
    }
    let this = env::current_exe().expect("a test knows its own path");
    let name = "a_byte_of_an_input_takes_a_bounded_number_of_bytes";
    for case in 0..all().len() {
        let out = Command::new(&this)
            .args([name, "--exact", "--nocapture"])
            .env(CASE, case.to_string())
            .output()
            .expect("a test can run itself");
        let told = String::from_utf8_lossy(&out.stdout);
        let wrong = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{told}{wrong}");
        let line = told.lines().find(|l| l.contains(MEASURED));
        println!("{}", line.unwrap_or_else(|| panic!("no measure: {told}")));
    }
}

/// What the line of a measure has in it.
const MEASURED: &str = "bytes for each";

fn measure(case: Case) {
    let shape = cases("Shape", [("dot", vec![]), ("line", vec![opt("x", T::Int)])]);
    let pair = record("Pair", [opt("a", T::Int), opt("b", T::Str)]);
    let world = World::new([shape, pair], [case.ty.clone()]);
    let (ty, boundary, input) = (&case.ty, case.boundary, case.input.as_bytes());
    let taken = inside(&world, |cx, world, _| {
        let program = world.program(ty);
        let mut findings = Findings::new();
        let before = resident();
        let read = json::read(cx, program, boundary, 0, input, &mut findings);
        // All that came of it is still there.
        let taken = resident().saturating_sub(before);
        let refused = match read {
            Ok(_) => None,
            Err(Refused::NotJson(reason)) => Some(reason),
            Err(Refused::Fault(fault)) => panic!("{fault:?}"),
        };
        assert_eq!(refused, case.refused, "{ty:?} at {boundary:?}");
        taken
    });
    let (each, most) = (taken as f64 / input.len() as f64, case.most);
    println!("{ty:?} at {boundary:?}: {each:.1} {MEASURED}, of {most}");
    assert!(each <= most as f64, "{ty:?} at {boundary:?}: {each:.1}");
}
