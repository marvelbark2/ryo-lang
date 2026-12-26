//! The conformance cases of `ryo.toml` (`conformance/25-config/toml/`)
//! against the configuration reader alone.
//!
//! The suite's runner has the same cases checked as whole packages. It sees
//! which rules refuse one, and nothing of the values that are read or of what
//! a start does with the environment, which is what this test compares.
//!
//! The cases were written from §25.2, §25.6 and §2.6, not from the reader.
//! For each case this test reads `package/ryo.toml` with
//! [`config::read_for_check`], as `ryo check` does, and checks, by kind:
//!
//! - **accept**: the file reads with no error, and every value of
//!   `expect/config.toml` `[values]` is the value the reader gives
//!   (§25.2's types and defaults; durations by §2.6(4));
//! - **reject**: the set of rule ids of the errors equals
//!   `expect.rejected_by` (§1.3(1): rules, never codes or wording), or
//!   `[reader] rejected_by` where the reader does not see all that is wrong;
//! - **script**: the file reads, and [`config::Config::resolve`] over the variables
//!   of `[setup] env` either fails with exactly `[startup] rejected_by`
//!   (`start_fails`) or gives the values of `[startup.values]` (§25.2(1)).
//!
//! The errors are those of the reading and those of the checks that need
//! the program, which run on the reading's [`Outline`] whatever else the
//! file holds (§29.1(3)). A case whose program has sources
//! (`package/*.ryo`) depends on what they declare. The reader does not see
//! them, so `expect/config.toml` `[program]` states it by hand and this test
//! passes it to those checks ([`Outline::check_database`],
//! [`Outline::check_job_queue`], [`Outline::check_mail`]). Those cases are
//! listed as such in the output.

#[path = "config/case.rs"]
mod case;
#[path = "config/expect.rs"]
mod expect;

use case::{Case, Kind};
use ryo_base::{Diagnostic, FileId, SourceDb, Span};
use ryo_driver::check::MemoryLayer;
use ryo_driver::config::{self, DatabaseUse, MapEnvironment, Need, Outline};
use std::collections::BTreeSet;
use std::fs;

/// The rule ids of the errors among `diagnostics`.
fn error_rules<'a>(diagnostics: impl IntoIterator<Item = &'a Diagnostic>) -> BTreeSet<String> {
    diagnostics
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| d.rule().to_owned())
        .collect()
}

fn database_use(kind: &str, id: &str) -> DatabaseUse {
    match kind {
        "table" => DatabaseUse::Table,
        "job" => DatabaseUse::Job,
        "event" => DatabaseUse::Event,
        "session" => DatabaseUse::Session,
        "shared_rate" => DatabaseUse::SharedRate,
        "idempotent_route" => DatabaseUse::IdempotentRoute,
        "once" => DatabaseUse::Once,
        "topic" => DatabaseUse::Topic,
        "mail_queue" => DatabaseUse::MailQueue,
        other => panic!("{id}: [program] database use `{other}` is not known"),
    }
}

/// The rules of the errors the checks that need the program report, for
/// what `[program]` says the sources declare. `at` is a position in the
/// sources (they are not parsed, so it is their start).
fn program_rules(outline: &Outline, case: &Case, at: Span) -> BTreeSet<String> {
    let p = &case.lane.program;
    let uses: Vec<Need<DatabaseUse>> = p
        .database_uses
        .iter()
        .map(|(kind, name)| Need {
            kind: database_use(kind, &case.id),
            name: name.clone(),
            span: at,
        })
        .collect();
    let mut found: Vec<Diagnostic> = Vec::new();
    found.extend(outline.check_database(&uses));
    for (job, queue) in &p.jobs {
        found.extend(outline.check_job_queue(job, queue, at));
    }
    found.extend(outline.check_mail(&vec![at; p.mail_senders]));
    error_rules(&found)
}

fn compare(
    problems: &mut Vec<String>,
    what: &str,
    pairs: &[(String, toml::Value)],
    startup: bool,
    actual: impl Fn(&str) -> expect::Val,
) {
    for (key, value) in pairs {
        match expect::expected(key, value, startup) {
            Err(e) => problems.push(format!("expect/config.toml {what}: {e}")),
            Ok(want) => {
                let got = actual(key);
                if got != want {
                    problems.push(format!("{what} {key}: expected {want:?}, got {got:?}"));
                }
            }
        }
    }
}

/// Every way `case` does not hold.
fn check(case: &Case) -> Vec<String> {
    let mut problems = Vec::new();
    let mut db = SourceDb::new();
    let file = db
        .add("ryo.toml", case.manifest.clone())
        .expect("a small file");
    let mut at = Span::empty(file, 0);
    for (name, text) in &case.sources {
        let source: FileId = db.add(name.clone(), text.clone()).expect("a small file");
        at = Span::empty(source, 0);
    }
    let seen = case.lane.reader_rejected_by.as_ref();
    let want = seen.unwrap_or(&case.rejected_by);
    let want: BTreeSet<String> = want.iter().cloned().collect();

    let reading = config::read_for_check(&db, file);
    let mut got = error_rules(&reading.diagnostics);
    got.extend(program_rules(&reading.outline, case, at));
    if got != want {
        if want.is_empty() {
            problems.push(format!("rejected by {got:?}; expected acceptance"));
        } else {
            problems.push(format!("rejected by {got:?}; expected {want:?}"));
        }
        return problems;
    }

    // The two entry points agree, and a clean file's outline is its
    // configuration's.
    match (config::read(&db, file), &reading.config) {
        (Ok(config), Some(same)) if config == *same => {}
        (Err(diagnostics), None) if diagnostics == reading.diagnostics => {}
        _ => problems.push("read and read_for_check disagree".to_owned()),
    }
    let Some(config) = reading.config else {
        return problems;
    };
    if config.outline() != reading.outline {
        problems.push("the outline of the clean file is not its configuration's".to_owned());
    }
    compare(&mut problems, "[values]", &case.lane.values, false, |key| {
        expect::read(&config, key)
    });

    if case.kind == Kind::Script {
        let mut env = MapEnvironment::new();
        for (name, value) in &case.env {
            env = env.with(name.clone(), value.clone());
        }
        match (config.resolve(&env), &case.lane.startup_rejected_by) {
            (Ok(_), Some(want)) => {
                problems.push(format!(
                    "startup succeeded; expected it to fail by {want:?}"
                ));
            }
            (Ok(resolved), None) => {
                compare(
                    &mut problems,
                    "[startup.values]",
                    &case.lane.startup_values,
                    true,
                    |key| expect::resolved(&resolved, key),
                );
            }
            (Err(diagnostics), Some(want)) => {
                let got = error_rules(&diagnostics);
                let want: BTreeSet<String> = want.iter().cloned().collect();
                if got != want {
                    problems.push(format!("startup failed by {got:?}; expected {want:?}"));
                }
            }
            (Err(diagnostics), None) => {
                problems.push(format!(
                    "startup failed by {:?}; expected it to start",
                    error_rules(&diagnostics)
                ));
            }
        }
    }
    problems
}

#[test]
fn every_case_holds() {
    let cases = case::all();
    let mut failures = Vec::new();
    for case in &cases {
        for problem in check(case) {
            failures.push(format!("{}: {problem}", case.id));
        }
    }
    let by_hand: Vec<&str> = cases
        .iter()
        .filter(|c| !c.sources.is_empty())
        .map(|c| c.id.as_str())
        .collect();
    println!(
        "{} cases; {} with sources whose declarations are given by hand in [program] \
         (the sources are not parsed): {}",
        cases.len(),
        by_hand.len(),
        by_hand.join(", ")
    );
    assert!(
        failures.is_empty(),
        "{} of {} cases do not hold:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

/// The file `ryo.toml` of a case without one of its keys, such as
/// `database.url`.
fn without(case: &Case, key: &str) -> String {
    let mut manifest: toml::Table = case.manifest.parse().expect("the file is TOML");
    let (sections, last) = key.rsplit_once('.').expect("a key in a section");
    let mut section = &mut manifest;
    for name in sections.split('.') {
        let inner = section.get_mut(name).and_then(toml::Value::as_table_mut);
        section = inner.unwrap_or_else(|| panic!("{}: no section `{name}`", case.id));
    }
    let gone = section.remove(last);
    assert!(gone.is_some(), "{}: `{key}` is not written", case.id);
    manifest.to_string()
}

/// That a program is accepted because `ryo.toml` has a setting shows something
/// only if the program would be refused without the setting. As long as
/// `ryo check` does not refuse it, the case has to wait
/// (`conformance/not-yet.toml`); once it does, the case must not wait.
#[test]
fn a_case_waits_as_long_as_nobody_looks_at_its_setting() {
    let list = case::workspace().join("conformance/not-yet.toml");
    let list = fs::read_to_string(list).expect("conformance/not-yet.toml is readable");
    let list: toml::Table = list.parse().expect("conformance/not-yet.toml is TOML");
    // A line may name the case or a directory above it.
    let waits = |id: &str| {
        let parts: Vec<&str> = id.split('/').collect();
        (1..=parts.len()).any(|many| list.contains_key(&parts[..many].join("/")))
    };
    let mut settings = 0;
    for case in case::all() {
        if case.kind != Kind::Accept || case.lane.program.is_empty() {
            continue;
        }
        for (key, _) in &case.lane.values {
            let row = expect::row_of(key).expect("a key of the table");
            let rule = format!("R-25.2-T1-{row}");
            if !case.rules.contains(&rule) {
                continue;
            }
            settings += 1;
            let sources = case.sources.iter().cloned();
            let mut package: MemoryLayer = sources.collect();
            package.insert("ryo.toml", without(&case, key));
            let checked = ryo_driver::check(&package).expect("the package can be read");
            let refused = error_rules(&checked.diagnostics).contains(&rule);
            assert_eq!(
                waits(&case.id),
                !refused,
                "{}: without `{key}` the check refuses the program by {rule}: {refused}",
                case.id
            );
        }
    }
    assert!(settings >= 3, "only {settings} settings looked at");
}

/// The suite's runner parses the program of every case and resolves its names,
/// so no case may say that nobody has read its program. The comments are
/// compared as running text, since a sentence can go over the end of a line.
#[test]
fn no_case_says_that_its_program_is_unread() {
    let suite = case::workspace().join("conformance");
    for case in case::all() {
        let text = fs::read_to_string(suite.join(&case.id).join("case.toml"));
        let text = text.unwrap_or_else(|e| panic!("{}: {e}", case.id));
        let words: Vec<&str> = text.split_whitespace().filter(|w| *w != "#").collect();
        let says_so = words.join(" ").contains("not yet been parsed");
        assert!(!says_so, "{}: its program is parsed by the suite", case.id);
    }
}

/// The gaps in the task's conditions on the suite that are known and cannot
/// be closed by this task, each with the reason. The coverage test fails if
/// a gap here is closed (remove it) or if any other gap appears.
const KNOWN_GAPS: &[(&str, &str)] = &[];

/// The task's conditions on the suite (plan T-TL-02 and its brief): at least
/// 50 cases; for each key of §25.2 a case of kind `accept` that states the
/// key's value, a reject case, and a reject case of the wrong TOML type; and
/// cases for unknown keys, malformed durations, `env:NAME` set and unset at
/// startup, and the edition check. The gaps found must be exactly
/// [`KNOWN_GAPS`].
#[test]
fn the_suite_covers_every_key_and_every_kind_of_fault() {
    let cases = case::all();
    assert!(cases.len() >= 50, "only {} cases", cases.len());
    // Only what the reader itself refuses says something of the reader.
    let rejects = |c: &&Case| c.kind == Kind::Reject && c.lane.reader_rejected_by.is_none();
    let rejected_only_by =
        |c: &Case, rule: &str| c.rejected_by.len() == 1 && c.rejected_by[0] == rule;

    let mut gaps = Vec::new();
    for row in 1..=20u8 {
        let rule = format!("R-25.2-T1-{row}");
        let accepted = cases.iter().any(|c| {
            c.kind == Kind::Accept
                && c.lane
                    .values
                    .iter()
                    .any(|(k, _)| expect::row_of(k) == Some(row))
        });
        let rejected = cases
            .iter()
            .filter(rejects)
            .any(|c| c.rules.contains(&rule));
        let prefix = format!("25-config/toml/t{row:02}-");
        let wrong_type = cases
            .iter()
            .filter(rejects)
            .any(|c| c.id.starts_with(&prefix) && c.id.contains("-type-"));
        if !accepted {
            gaps.push(format!("row {row}: no accept case states its value"));
        }
        if !rejected {
            gaps.push(format!("row {row}: no reject case tests {rule}"));
        }
        if !wrong_type {
            gaps.push(format!(
                "row {row}: no reject case of the wrong type ({prefix}*-type-*)"
            ));
        }
    }

    let count = |f: &dyn Fn(&Case) -> bool| cases.iter().filter(|c| f(c)).count();
    let unknown = count(&|c| c.id.contains("/unknown-") && rejected_only_by(c, "R-25.2-2"));
    let durations =
        count(&|c| rejected_only_by(c, "R-25.2-2") && c.rules.iter().any(|r| r == "G-DURATION"));
    let env_set = count(&|c| {
        c.kind == Kind::Script
            && !c.start_fails
            && c.steps > 0
            && c.rules.iter().any(|r| r == "R-25.2-1")
    });
    let env_unset = count(&|c| {
        c.kind == Kind::Script
            && c.start_fails
            && c.lane.startup_rejected_by.as_deref() == Some(&["R-25.2-1".to_owned()][..])
    });
    let edition_accept = count(&|c| {
        c.kind == Kind::Accept
            && c.rules.iter().any(|r| r == "R-25.6-1")
            && c.lane.values.iter().any(|(k, _)| k == "package.edition")
    });
    let edition_reject =
        count(&|c| rejected_only_by(c, "R-25.2-T1-3") && c.rules.iter().any(|r| r == "R-25.6-1"));
    for (what, n, least) in [
        ("unknown keys", unknown, 5),
        ("malformed durations", durations, 10),
        ("env:NAME set at startup", env_set, 1),
        ("env:NAME unset at startup", env_unset, 1),
        ("edition accepted", edition_accept, 1),
        ("edition refused", edition_reject, 3),
    ] {
        if n < least {
            gaps.push(format!("{what}: {n} cases, at least {least} wanted"));
        }
    }
    for (gap, why) in KNOWN_GAPS {
        println!("known gap: {gap} ({why})");
    }
    let known: Vec<&str> = KNOWN_GAPS.iter().map(|(gap, _)| *gap).collect();
    assert_eq!(
        gaps, known,
        "the gaps in the suite's coverage are not the known ones"
    );
}

/// Every rule a case names is in `spec/rules.json`, and every issue is an
/// issue id as the case format states it: `SF-` and two digits or more (an
/// entry of plan ch. 19), or `SFI-` and one digit or more (an issue found
/// during implementation).
#[test]
fn every_cited_rule_is_in_the_registry() {
    let registry = fs::read_to_string(case::workspace().join("spec/rules.json"))
        .expect("spec/rules.json is readable");
    let ids: BTreeSet<&str> = registry
        .split("\"id\": \"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .collect();
    assert!(
        ids.len() > 1000,
        "spec/rules.json: only {} ids read",
        ids.len()
    );
    let mut unknown = Vec::new();
    for case in case::all() {
        let startup = case.lane.startup_rejected_by.iter().flatten();
        for rule in case.rules.iter().chain(&case.rejected_by).chain(startup) {
            if !ids.contains(rule.as_str()) {
                unknown.push(format!("{}: {rule}", case.id));
            }
        }
        for issue in &case.issues {
            let digits =
                |n: &str, least: usize| n.len() >= least && n.bytes().all(|b| b.is_ascii_digit());
            let ok = match issue.strip_prefix("SFI-") {
                Some(n) => digits(n, 1) && !n.starts_with('0'),
                None => issue.strip_prefix("SF-").is_some_and(|n| digits(n, 2)),
            };
            assert!(ok, "{}: `{issue}` is neither SF-NN nor SFI-NN", case.id);
        }
    }
    assert!(
        unknown.is_empty(),
        "not in spec/rules.json:\n{}",
        unknown.join("\n")
    );
}

/// The text of the fenced `toml` block that follows `marker` in `text`.
fn block_after<'a>(text: &'a str, marker: &str) -> &'a str {
    let at = text
        .find(marker)
        .unwrap_or_else(|| panic!("conformance/README.md no longer says {marker:?}"));
    let rest = &text[at..];
    let open = rest.find("```toml\n").expect("a toml block follows") + "```toml\n".len();
    let len = rest[open..].find("```").expect("the block ends");
    &rest[open..open + len]
}

/// The manifest the suite's runner gives a case without `package/ryo.toml`
/// (`conformance/README.md`), with and without its database section, must
/// read cleanly, or every case of every lane would be rejected.
#[test]
fn the_runner_default_manifest_is_accepted() {
    let readme = fs::read_to_string(case::workspace().join("conformance/README.md"))
        .expect("conformance/README.md is readable");
    let manifest = block_after(&readme, "the runner supplies this manifest:");
    let database = block_after(&readme, "when the case needs a database, also:");
    for (text, url) in [
        (manifest.to_owned(), expect::Val::Absent),
        (
            format!("{manifest}\n{database}"),
            expect::Val::Env("DATABASE_URL".to_owned()),
        ),
    ] {
        let mut db = SourceDb::new();
        let file = db.add("ryo.toml", text).expect("a small file");
        let config = config::read(&db, file).unwrap_or_else(|d| {
            panic!(
                "the runner's default manifest is rejected by {:?}",
                error_rules(&d)
            )
        });
        assert_eq!(
            expect::read(&config, "package.name"),
            expect::Val::Text("case".to_owned())
        );
        assert_eq!(
            expect::read(&config, "app.origin"),
            expect::Val::List(vec![expect::Val::Text("http://case.test".to_owned())])
        );
        assert_eq!(expect::read(&config, "database.url"), url);
    }
}
