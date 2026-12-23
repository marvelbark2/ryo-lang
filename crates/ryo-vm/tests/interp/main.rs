//! The interpreter runs code and does what the notes of `ryo_ir::lir` say.
//!
//! - `harness`: runs a case in one of many ways, and checks each time that
//!   nothing is left behind;
//! - `examples`: the examples of `ryo_ir`;
//! - `cases`: the functions of `interp_cases`, which are for other crates
//!   too;
//! - `coverage`: whether they have every instruction and every fault;
//! - `depth`: 2,000 frames, and one more;
//! - `frames`: the memory of a chain;
//! - `model`: random programs against a model of them;
//! - `odd`: what an accepted image cannot show: a panic, a `let` that is not
//!   there, the types of others, two results;
//! - `ways`: every way out of each of them;

mod cases;
mod coverage;
mod depth;
mod examples;
mod frames;
mod harness;
#[path = "../interp_cases/mod.rs"]
mod interp_cases;
mod model;
mod odd;
mod ways;
