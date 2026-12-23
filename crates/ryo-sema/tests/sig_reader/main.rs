//! The signature reader (`ryo_sema::sig`): what it returns, what it refuses
//! and where, the rule on overloads, the embedded library, libraries that ask
//! much of it, small types by the thousand, and noise.
//!
//! The fixtures are manifest texts of an invented library.

mod library;
mod limits;
mod mutations;
mod overloads;
mod reading;
mod refusals;
mod relations;
mod support;
