//! How much memory the answer to a hostile form takes. The memory measured is
//! that of the process, so this is the only test here.

#![forbid(unsafe_code)]

mod form_support;

use std::process::Command;

use form_support::*;
use ryo_codec::form::{self, BadRequest, MAX_PATHS, Pairs, Refused};
use ryo_codec::text::Findings;

/// Memory of this process in KiB: the most that it ever had where the system
/// tells it (Linux), or else what it has now.
fn resident_kib() -> usize {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
        return line.split_whitespace().nth(1).unwrap().parse().unwrap();
    }
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .expect("ps runs");
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

/// `Tree { f0: int, .., f19: int, all: [Tree]? }`, and the type of the errors.
fn world() -> World {
    let mut fields: Vec<F> = (0..20).map(|i| req(format!("f{i}"), T::Int)).collect();
    fields.push(opt("all", T::rec("Tree").list()));
    let error = ["field", "code", "message"].map(|n| req(n, T::Str));
    World::new(
        vec![decl("Tree", fields), decl("FieldError", error)],
        &[T::rec("Tree"), T::rec("FieldError").list()],
        vec![],
    )
}

/// Reads the body and makes its field errors: the length of their paths, or
/// why there are none, and the memory while all of it is there.
fn answer(world: &World, body: &str) -> (Result<usize, BadRequest>, usize) {
    with_program(world, world.root(0), |cx, _, _, program| {
        let pairs = Pairs::strict(body.as_bytes()).unwrap();
        let mut findings = Findings::new();
        let read = form::read(cx, program, BODY, &pairs, &mut |_| None, &mut findings);
        match read {
            Ok(_) => {}
            Err(Refused::BadRequest(reason)) => return (Err(reason), resident_kib()),
            Err(Refused::Fault(fault)) => panic!("{}", fault.message),
        }
        let list = world.desc(&T::rec("FieldError").list());
        let list = cx.descs().get(list).unwrap();
        let errors = findings.problems.field_errors(cx, list).unwrap();
        let mut len = 0;
        let mut i = 0;
        while let Some(error) = errors.val().list_get(i) {
            let field = error.as_obj().unwrap().field(0).unwrap();
            len += field.as_obj().unwrap().str().unwrap().len();
            i += 1;
        }
        assert_eq!(i, findings.problems.len());
        (Ok(len), resident_kib())
    })
}

#[test]
fn a_long_index_costs_no_more_than_the_paths_may() {
    let world = world();
    // 31 trees in one another, and the index of the second stands in the path
    // of each number that is missing below it: more than 600 of them.
    let body = |digits: usize| {
        let deep = "all.0.".repeat(29);
        format!("all.{}.{deep}f0=1", "9".repeat(digits))
    };
    let before = resident_kib();
    // The index is not twice there while it is short enough.
    let most = MAX_PATHS / (30 * 21) - 200;
    let (length, peak) = answer(&world, &body(most));
    let length = length.unwrap();
    assert!(
        length > MAX_PATHS * 9 / 10 && length <= MAX_PATHS,
        "{length}"
    );
    let grown = peak.saturating_sub(before) * 1024;
    assert!(grown < 3 * MAX_PATHS, "{grown} bytes for {length}");
    // A body of 200 KB, which would have paths of 124 MB.
    let (length, peak) = answer(&world, &body(200_000));
    let grown = peak.saturating_sub(before) * 1024;
    assert!(grown < 3 * MAX_PATHS, "{grown} bytes for {length:?}");
    assert_eq!(length, Err(BadRequest::PathsTooLong));
}
