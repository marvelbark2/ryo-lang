//! The programs of the conformance suite, each formatted as a tool formats a
//! file ([`steps`](super::steps)): with the crate's own parser before and after.

use std::fs;
use std::path::{Path, PathBuf};

use ryo_base::SourceDb;
use ryo_syntax::parse::decl;

use super::steps::{Kept, rewrite};

/// How many programs without an error the suite has at the least.
const PROGRAMS: usize = 1500;

/// The source files below `dir`.
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    for entry in entries {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "ryo") {
            out.push(path);
        }
    }
}

/// Whether the loader or the parser finds an error in a file.
fn has_error(bytes: &[u8]) -> bool {
    let mut db = SourceDb::new();
    let loaded = db.load("a.ryo", bytes.to_vec()).expect("a new name");
    let parse = decl::parse(db.file(loaded.file).text(), loaded.file);
    let mut all = loaded.diagnostics.iter().chain(&parse.diagnostics);
    all.any(|d| d.is_error())
}

/// A file without an error is formatted, says the same then, and a second run
/// changes nothing. One with an error is refused, and no other is.
#[test]
fn the_programs_of_the_suite() {
    let suite = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance");
    let mut paths = Vec::new();
    sources(&suite, &mut paths);
    paths.sort();
    let mut formatted = 0;
    let mut wrong = Vec::new();
    for path in &paths {
        let bytes = fs::read(path).expect("a source file");
        let what = match (rewrite(&bytes), has_error(&bytes)) {
            (Ok(_), false) => {
                formatted += 1;
                continue;
            }
            (Err(Kept::Refused(_)), true) => continue,
            (Ok(_), true) => "it has an error, and is formatted".to_owned(),
            (Err(Kept::Refused(refusal)), false) => refusal.to_string(),
            (Err(Kept::Wrong(what)), _) => what,
        };
        wrong.push(format!("{}: {what}", path.display()));
    }
    println!("{formatted} of {} files have no error", paths.len());
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(formatted >= PROGRAMS, "only {formatted} files");
}
