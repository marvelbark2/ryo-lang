//! The surface of the library: the names the specification gives it against
//! the entries of the manifest under `std/sig/`.
//!
//! The lint is in `lint/`, and its documentation has its rules. The other
//! modules test it on invented specifications and, in the tests whose path
//! has `real_specification`, run it on the real one (see `spec_path`).

mod cases_spec_surface;
mod cases_surface;
mod checks;
mod lint;
mod manifest_surface;
mod real_specification_library_surface;
mod spec_path;
