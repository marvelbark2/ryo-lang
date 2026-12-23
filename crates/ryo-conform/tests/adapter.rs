//! The adapter over `ryo-driver`: cases of each kind, from their files to
//! their outcomes.

mod support;

use ryo_conform::case::{CaseResult, Mode, Outcome, RunOptions, run_suite};
use ryo_conform::driver::RyoDriver;
use support::Cases;

const NOWHERE: &str = "fn a() -> int { nowhere }\n";
const SCRIPT: &str = "kind = \"script\"\nrules = [\"R-1.3-1\"]\n\n[[step]]\n\
    request = { target = \"/\" }\nexpect = { status = 200 }\n";

/// Runs one case whose program is one file.
fn run(manifest: &str, main: &str) -> CaseResult {
    let cases = Cases::new();
    cases.case("one", manifest);
    cases.file("one/package/main.ryo", main.as_bytes());
    let suite = cases.load(&support::registry());
    assert!(suite.errors.is_empty(), "{:?}", suite.errors);
    let mut results = run_suite(&suite, &RyoDriver, &RunOptions::default());
    results.pop().expect("one case, one result")
}

fn reject(rule: &str) -> String {
    format!("kind = \"reject\"\nrules = [\"{rule}\"]\n\n[expect]\nrejected_by = [\"{rule}\"]\n")
}

/// The names of the outcomes: that of the check, then those of the modes.
fn names(result: &CaseResult) -> Vec<&str> {
    let modes = result.modes.iter().map(|one| &one.outcome);
    [&result.check]
        .into_iter()
        .chain(modes)
        .map(Outcome::name)
        .collect()
}

#[test]
fn an_accept_case_passes_in_every_mode_or_in_none() {
    let accept = "kind = \"accept\"\nrules = [\"R-4.5-1\"]\n";
    assert_eq!(names(&run(accept, "fn a() -> int { 1 }\n")), ["passed"; 5]);
    let wrong = run(accept, NOWHERE);
    assert_eq!(names(&wrong), ["failed"; 5]);
    let rule = ryo_driver_says(NOWHERE);
    assert!(wrong.check.detail().contains(&rule), "{:?}", wrong.check);
}

#[test]
fn a_reject_case_wants_its_own_rule() {
    let refused = ryo_driver_says(NOWHERE);
    assert_eq!(names(&run(&reject(&refused), NOWHERE)), ["passed"; 5]);
    assert_eq!(names(&run(&reject("R-2.1-1"), NOWHERE)), ["failed"; 5]);
    let good = "fn a() -> int { 1 }\n";
    assert_eq!(names(&run(&reject(&refused), good)), ["failed"; 5]);
}

/// The rule by which a program of one file is refused.
fn ryo_driver_says(main: &str) -> String {
    let toml = "[package]\nname = \"one\"\nedition = \"1\"\nkind = \"lib\"\n";
    let files = [("ryo.toml", toml), ("main.ryo", main)];
    let files: ryo_driver::check::MemoryLayer = files.into_iter().collect();
    let checked = ryo_driver::check(&files).expect("the package can be read");
    let [one] = &checked.diagnostics[..] else {
        panic!("{:?}", checked.diagnostics);
    };
    one.rule().to_owned()
}

#[test]
fn without_a_way_to_run_it_an_accepted_program_shows_nothing() {
    let result = run(SCRIPT, "get \"/\" () { \"\" }\n");
    let outcomes: Vec<&Outcome> = result.modes.iter().map(|one| &one.outcome).collect();
    assert_eq!(outcomes.len(), Mode::ALL.len());
    for outcome in outcomes {
        assert!(
            matches!(outcome, Outcome::Unsupported { .. }),
            "{outcome:?}"
        );
    }
    // But a program that is refused fails, whatever was to be done with it.
    let result = run(SCRIPT, NOWHERE);
    assert!(
        result.modes.iter().all(|one| one.outcome.is_failure()),
        "{result:?}"
    );
}

/// A manifest that says in addition that the case needs a database.
fn needing(manifest: &str) -> String {
    format!("needs = [\"database\"]\n{manifest}")
}

#[test]
fn a_program_is_checked_whether_or_not_there_is_a_database() {
    let table = "table Berth {\n  name: str\n}\n";
    let accept = needing("kind = \"accept\"\nrules = [\"R-4.5-1\"]\n");
    assert_eq!(names(&run(&accept, table)), ["passed"; 5]);
    let wrong = format!("{table}\n{NOWHERE}");
    assert_eq!(names(&run(&accept, &wrong)), ["failed"; 5]);
    let reject = needing(&reject(&ryo_driver_says(NOWHERE)));
    assert_eq!(names(&run(&reject, &wrong)), ["passed"; 5]);
    // A refusal that does not come is a failure here as anywhere.
    assert_eq!(names(&run(&reject, table)), ["failed"; 5]);
}

#[test]
fn what_comes_after_the_check_waits_for_a_database() {
    let script = needing(SCRIPT);
    let result = run(&script, "get \"/\" () { \"\" }\n");
    assert_eq!(names(&result)[0], "passed");
    assert_eq!(names(&result)[1..], ["need-unavailable"; 4]);
    assert_eq!(names(&run(&script, NOWHERE)), ["failed"; 5]);
    // So does what only the database can say of a program.
    let reject = needing(&reject("R-20.4-1"));
    let result = run(&reject, "fn a() -> int { 1 }\n");
    assert_eq!(names(&result), ["need-unavailable"; 5]);
}
