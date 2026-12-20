//! One constant for each registered diagnostic code.
//!
//! The constants are generated at build time from `crates/ryo-base/codes/*.toml`
//! (see [`crate::registry`] for the format), one per `[[code]]` entry, named
//! by the code's id. Each one's documentation gives its severity, the rule of
//! the specification it stands for and its registry file. Write
//! `codes::SRC0001` at a call site; a code that is not registered does not
//! compile.

include!(concat!(env!("OUT_DIR"), "/codes.rs"));
