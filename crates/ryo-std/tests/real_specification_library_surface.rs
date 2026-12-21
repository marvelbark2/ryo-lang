//! The library-surface lint against the real specification: the names §26
//! gives against the manifest under `std/sig/`, a ratchet against
//! `tests/surface/expected-gaps.txt`.
//!
//! The specification is not in the repository (owner decision OD-1), so the
//! test is ignored by default and reads it from `$RYO_SPEC`:
//!
//! ```sh
//! RYO_SPEC=<path to the specification> cargo test -p ryo-std -- --ignored
//! ```
//!
//! `RYO_UPDATE_GAPS=1` rewrites the gap file with the current gaps. Names in
//! the manifest that §26 does not give always fail.

use ryo_std::manifest::std_library;
use ryo_std::manifest::surface::{Lint, chapter, gap_file, parse_gap_file};
use std::path::PathBuf;

/// The qualifiers §26 uses as modules of the library. §26 writes a module's
/// function and a method on a value alike (`q.f(a)`) and lists no modules,
/// so this list is the lint's reading of the chapter; the lint fails on a
/// name here that the chapter never uses as a qualifier.
const MODULES: &[&str] = &[
    "auth", "cors", "crypto", "fs", "http", "jobs", "log", "mail", "math", "metrics", "random",
    "storage",
];

fn gap_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/surface/expected-gaps.txt")
}

#[test]
#[ignore = "needs RYO_SPEC=<path to the specification>; run with --ignored"]
fn real_specification_library_surface() {
    let Some(spec_path) = std::env::var_os("RYO_SPEC") else {
        panic!("RYO_SPEC not set: lint not run");
    };
    let spec = std::fs::read_to_string(&spec_path).unwrap_or_else(|e| {
        panic!(
            "reading RYO_SPEC ({}): {e}",
            PathBuf::from(&spec_path).display()
        )
    });
    let text = chapter(&spec, "26")
        .expect("the specification has a chapter whose heading starts with `## 26.`");
    let library = std_library().unwrap_or_else(|e| panic!("the manifest is malformed: {e}"));

    let path = gap_path();
    let file = std::fs::read_to_string(&path).unwrap_or_default();
    let expected = parse_gap_file(&file).unwrap_or_else(|e| panic!("{}: {e}", path.display()));

    let mut lint = Lint::run(text, MODULES, library, &expected);
    print!("{}", lint.report());

    if std::env::var_os("RYO_UPDATE_GAPS").is_some_and(|v| v == "1") {
        let fresh = gap_file(&lint.gaps.missing);
        if fresh != file {
            std::fs::write(&path, &fresh).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            println!("RYO_UPDATE_GAPS=1: rewrote {}", path.display());
        }
        let updated = parse_gap_file(&fresh).expect("a gap file just written");
        lint = Lint::run(text, MODULES, library, &updated);
    }

    assert!(
        lint.passes(),
        "the library surface does not match §26 (report above): {} new gaps, {} stale gap-file entries, {} names §26 does not give, {} module names never used",
        lint.ratchet.new_gaps.len(),
        lint.ratchet.stale.len(),
        lint.ratchet.extra.len(),
        lint.surface.unused_modules.len(),
    );
}
