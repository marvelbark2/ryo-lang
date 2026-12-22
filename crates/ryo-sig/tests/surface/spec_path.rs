//! Where a test that reads the specification finds it (D-51).
//!
//! The specification is not in the repository, so its path is given in the
//! variable `RYO_SPEC`. A test that needs it has `real_specification` in its
//! path, by which a run without the specification skips it; it is ignored
//! with a reason that names the variable; and it reads the path here, so
//! that a run that neither skips it nor sets the variable fails.

use std::ffi::OsString;
use std::path::PathBuf;

/// The path given in `RYO_SPEC`, whose value is `value`.
///
/// # Panics
///
/// If the variable is not set.
pub fn spec_path_from(value: Option<OsString>) -> PathBuf {
    match value {
        Some(path) => PathBuf::from(path),
        None => panic!(
            "RYO_SPEC is not set: this test reads the specification; set it to the path, or skip the tests named `real_specification`"
        ),
    }
}

#[test]
fn a_path_is_taken_as_given() {
    assert_eq!(
        spec_path_from(Some(OsString::from("a dir/spec.md"))),
        PathBuf::from("a dir/spec.md")
    );
}

#[test]
#[should_panic(expected = "RYO_SPEC")]
fn unset_panics() {
    let _ = spec_path_from(None);
}
