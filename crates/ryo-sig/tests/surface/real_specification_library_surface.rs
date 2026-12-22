//! The library-surface lint against the real specification: the names §26
//! gives, itself and through the sections it cites, and those of the outside
//! rows, against the manifest under `std/sig/`, a ratchet against
//! `tests/surface/expected-gaps.txt`.
//!
//! The specification is not in the repository (owner decision OD-1), so the
//! test is ignored by default, like every test that needs `RYO_SPEC`, and
//! reads it from `$RYO_SPEC`; run without it, it fails with a message that
//! names the variable (see `spec_path`). Its path contains
//! `real_specification`, which the gate's long job skips when `RYO_SPEC` is
//! unset.
//!
//! ```sh
//! RYO_SPEC=<path to the specification> cargo test -p ryo-sig \
//!   --test surface real_specification -- --ignored --nocapture
//! ```
//!
//! The report (every name, the keys that need several entries, the gaps of
//! each §26 subsection and outside row, the citations followed and not
//! followed, what the checks refuse, the lines to delete from the gap file)
//! is printed; `--nocapture` shows it when the test passes, and a failure
//! shows it always.
//!
//! `RYO_UPDATE_GAPS=1` rewrites the gap file with the current gaps. Names in
//! the manifest that the specification does not give, module names never
//! used, references and outside rows that do not match the specification,
//! and entries that the checks refuse always fail.

use crate::lint::{
    Lint, SPEC_MODULES, SPEC_OUTSIDE, SPEC_REFERENCES, extract_spec, gap_file, parse_gap_file,
};
use crate::spec_path::spec_path_from;
use ryo_sig::std_library;
use std::path::PathBuf;

fn gap_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/surface/expected-gaps.txt")
}

#[test]
#[ignore = "needs RYO_SPEC=<path to the specification>; run with --ignored"]
fn real_specification_library_surface() {
    let spec_path = spec_path_from(std::env::var_os("RYO_SPEC"));
    let spec = std::fs::read_to_string(&spec_path)
        .unwrap_or_else(|e| panic!("reading RYO_SPEC ({}): {e}", spec_path.display()));
    let surface = extract_spec(&spec, SPEC_MODULES, SPEC_REFERENCES, SPEC_OUTSIDE)
        .expect("the specification has a chapter whose heading starts with `## 26.`");
    let library = std_library().unwrap_or_else(|e| panic!("the manifest is malformed: {e}"));

    let path = gap_path();
    let file = std::fs::read_to_string(&path).unwrap_or_default();
    let expected = parse_gap_file(&file).unwrap_or_else(|e| panic!("{}: {e}", path.display()));

    let mut lint = Lint::new(surface.clone(), library, &expected);
    print!("{}", lint.report());

    if std::env::var_os("RYO_UPDATE_GAPS").is_some_and(|v| v == "1") {
        let fresh = gap_file(&lint.gaps.missing);
        if fresh != file {
            std::fs::write(&path, &fresh).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            println!("RYO_UPDATE_GAPS=1: rewrote {}", path.display());
        }
        let updated = parse_gap_file(&fresh).expect("a gap file just written");
        lint = Lint::new(surface, library, &updated);
    }

    assert!(
        lint.passes(),
        "the library surface does not match the specification (report above): {} new gaps, {} stale gap-file entries, {} names the specification does not give, {} module names never used, {} reference faults, {} refused by the checks",
        lint.ratchet.new_gaps.len(),
        lint.ratchet.stale.len(),
        lint.ratchet.extra.len(),
        lint.surface.unused_modules.len(),
        lint.surface.reference_faults.len(),
        lint.findings.len(),
    );
}
