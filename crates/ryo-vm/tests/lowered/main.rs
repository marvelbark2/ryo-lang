//! Code that is lowered from whole programs does what the programs say.
//!
//! The programs are those of the tests of `ryo-ir`, which print and verify
//! their code and may not see this crate. So each stands there once, with what
//! its runs give, and is run here **(I)**.
//!
//! - `cases`: each of them, a run in a turn of its own;
//! - `chain`: a run without a task, for a program with a `let`, and to see all
//!   that is in a value;
//! - `examples`: the examples of `ryo_ir`, from their sources;
//! - `model`: random programs against a model of the language;
//! - `natives`: the part of a library that they call;
//! - `readers`: loops over what arrives;
//! - `savepoints`: the marks of a `catch` (§19.5(1)), against effects that write
//!   down what is asked of them;
//! - `signals`: what runs when a signal comes, and what goes on then.

mod cases;
mod chain;
mod examples;
#[path = "../interp_cases/mod.rs"]
mod interp_cases;
mod model;
mod natives;
#[path = "../on_task/mod.rs"]
mod on_task;
#[path = "../../../ryo-ir/tests/lower/programs/mod.rs"]
mod programs;
mod readers;
mod savepoints;
mod signals;
