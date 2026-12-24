//! The interpreter runs code and does what the notes of `ryo_ir::lir` say.
//!
//! - `harness`: runs a case in one of many ways, and checks each time that
//!   nothing is left behind;
//! - `drawn`: functions drawn instruction by instruction, against what each
//!   instruction means;
//! - `ends`: a runtime that ends its plans as natives end their calls;
//! - `examples`: the examples of `ryo_ir`;
//! - `cases`: the functions of `interp_cases`, which are for other crates
//!   too;
//! - `coverage`: whether they have every instruction and every fault;
//! - `depth`: 2,000 frames, and one more;
//! - `frames`: the memory of a chain;
//! - `model`: random programs against a model of them;
//! - `natives`: the natives that the examples call, without a task;
//! - `odd`: what an accepted image cannot show: a panic, a `let` that is not
//!   there, the types of others, two results, a savepoint that ends with a
//!   signal;
//! - `shared`: one program that several threads use;
//! - `updates`: updates over three levels that fail or not, whoever holds the
//!   objects on the way;
//! - `ways`: every way out of each of them;

mod cases;
mod coverage;
mod depth;
mod drawn;
mod ends;
mod examples;
mod frames;
mod harness;
#[path = "../interp_cases/mod.rs"]
mod interp_cases;
mod model;
mod natives;
mod odd;
#[path = "../on_task/mod.rs"]
mod on_task;
mod shared;
mod updates;
mod ways;
