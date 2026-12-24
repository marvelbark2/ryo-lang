//! Natives and function values, and the back end that runs programs with them
//! on the tasks of `ryo-rt`.
//!
//! - `absent`: plans and sources, which the back end does not have yet;
//! - `branches`: `parallel`;
//! - `calls`: natives, function values, loops and branches in a turn, and the
//!   signals that come meanwhile;
//! - `counts`: how many counts an object has around a call;
//! - `deferred`: deferred code and savepoints, with signals before and in them;
//! - `depth`: the limit of frames, and the stack that they take;
//! - `drops`: turns that are dropped in the middle;
//! - `generic`: natives with type arguments, and with a receiver;
//! - `links`: images and tables of natives that fit or not;
//! - `loaded`: the owner of a program, its `let`s, and what goes before what;
//! - `marks`: natives that wait and that call function values;
//! - `turns`: contexts and atoms;
//! - `values`: function values that a chain keeps, and those that are refused;
//! - `widths`: calls of natives with few words and with many.

#[path = "../interp_cases/mod.rs"]
mod interp_cases;
#[allow(dead_code, reason = "only its allocator is used")]
#[path = "../interp_cost/mod.rs"]
mod interp_cost;
#[path = "../on_task/mod.rs"]
mod on_task;

mod absent;
mod branches;
mod calls;
mod counts;
mod deferred;
mod depth;
mod drops;
mod generic;
mod links;
mod loaded;
mod marks;
mod turns;
mod values;
mod widths;

#[global_allocator]
static ALLOCATOR: loaded::Noting = loaded::Noting;
