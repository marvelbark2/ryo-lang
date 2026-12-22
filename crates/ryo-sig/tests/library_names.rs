//! The names that entries of the library use must be entries of the library
//! (README section 7.2): every error named on an `errors` line is an `error`
//! entry, and the owner of every `fn Type.name` is a type entry.
//!
//! It is a fact of the whole library, not a fault of a file, so
//! `Library::new` accepts files that break it, and this test checks it over
//! every embedded file. The tasks that write entries keep it green.

use ryo_sig::{Definition, Library, std_library};
use std::collections::HashSet;

/// A name that resolves to no entry, with the place where it is used.
#[derive(Debug, PartialEq, Eq)]
struct Unresolved {
    name: String,
    file: String,
    line: u32,
    column: u32,
}

/// Every name of `library` that does not resolve, in file-name order and
/// then in file order.
fn unresolved(library: &Library<'_>) -> Vec<Unresolved> {
    let types = || library.modules().iter().flat_map(|m| m.types());
    let errors: HashSet<&str> = types()
        .filter(|t| t.definition() == Definition::Error)
        .map(|t| t.name())
        .collect();
    // An owner may be any type entry, an error's included.
    let owners: HashSet<&str> = types().map(|t| t.name()).collect();

    let mut found = Vec::new();
    for module in library.modules() {
        let mut report = |name: &str, offset: u32| {
            let (line, column) = module.line_column(offset);
            found.push(Unresolved {
                name: name.to_owned(),
                file: module.file().to_owned(),
                line,
                column,
            });
        };
        for function in module.functions() {
            if let Some(owner) = function.owner().filter(|o| !owners.contains(o)) {
                report(owner, function.name_range().start());
            }
            let mut offset = function.errors_range().start();
            for name in function.errors().iter() {
                if !errors.contains(name) {
                    report(name, offset);
                }
                // The names are separated by a comma and one space.
                offset += u32::try_from(name.len() + ", ".len()).unwrap();
            }
        }
    }
    found
}

fn unresolved_in(files: &[(&'static str, &'static str)]) -> Vec<Unresolved> {
    let library = Library::parse(files.iter().copied()).unwrap_or_else(|e| panic!("{e}"));
    unresolved(&library)
}

fn at(name: &str, file: &str, line: u32, column: u32) -> Unresolved {
    Unresolved {
        name: name.to_owned(),
        file: file.to_owned(),
        line,
        column,
    }
}

const ERRORS: &str = "\
prelude faults
error Lost(at: str) -> 404
error Slow -> 503
type Error
    kind data
    builtin
";

const POST: &str = "\
module std.post
fn fetch(target: str) -> bytes
    effects net.read
    errors Lost, Slow, Stolen
    native post_fetch
";

const SEALS: &str = "\
prelude seals
type Seal
    kind handle
    native seals_seal
fn Seal.check(s: Seal) -> bool
    effects none
    errors none
    native seals_seal_check
fn Stamp.check(s: str) -> bool
    effects none
    errors none
    native seals_stamp_check
";

#[test]
fn every_name_of_the_library_resolves() {
    let library = std_library().unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(unresolved(library), []);
}

#[test]
fn an_error_that_no_entry_declares_is_found() {
    assert_eq!(
        unresolved_in(&[("faults.sig", ERRORS), ("post.sig", POST)]),
        [at("Stolen", "post.sig", 4, 24)]
    );
}

#[test]
fn an_owner_that_no_entry_declares_is_found() {
    assert_eq!(
        unresolved_in(&[("faults.sig", ERRORS), ("seals.sig", SEALS)]),
        [at("Stamp", "seals.sig", 9, 4)]
    );
}

#[test]
fn names_that_another_file_declares_resolve() {
    let more = "\
prelude more
error Stolen -> 451
type Stamp { made: str }
";
    assert_eq!(
        unresolved_in(&[
            ("faults.sig", ERRORS),
            ("more.sig", more),
            ("post.sig", POST),
            ("seals.sig", SEALS),
        ]),
        []
    );
}

/// A type that is no `error` entry is no error's name, the compiler's own
/// `Error` included; as an owner it is as good as any.
#[test]
fn only_an_error_entry_is_an_error() {
    let uses = "\
prelude uses
type Broken { at: int }
fn Error.message(e: Error) -> str
    effects none
    errors Broken, Error, Lost
    native uses_error_message
";
    assert_eq!(
        unresolved_in(&[("faults.sig", ERRORS), ("uses.sig", uses)]),
        [
            at("Broken", "uses.sig", 5, 12),
            at("Error", "uses.sig", 5, 20)
        ]
    );
}
