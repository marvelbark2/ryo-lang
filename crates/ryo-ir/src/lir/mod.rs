//! LIR: the code that both back ends execute.
//!
//! A checked program is lowered to LIR once. The interpreter runs it, the
//! Cranelift tier compiles it, an image carries it ([`crate::image`]), and
//! the two back ends may take turns within one run: which of them runs a
//! function cannot be observed (§11.1(3)). This module is the contract
//! between those who write LIR and those who execute it.
//!
//! | Module | Says |
//! |---|---|
//! | [`inst`] | the instructions: one enum, and one table of the same |
//! | [`table`] | the words in which the table speaks |
//! | [`operand`] | the parts of operands: branches, fields, steps of a path |
//! | [`reg`] | registers: their types, and who holds their count |
//! | [`ty`] | the types of a program, and the words of a value |
//! | [`func`] | functions: blocks, handlers, sites, positions, and how a failure finds its handler |
//! | [`frame`] | where the state of a function lies |
//! | [`abi`] | how a call ends, how a function is entered after a wait, natives |
//! | [`budget`] | what `signal_check` does |
//! | [`rules`] | the check of one instruction |
//! | [`builder`] | the check of a function, and its maps |
//! | [`sets`], [`wire`], [`id`] | how maps, integers and indices are packed |
//! | [`examples`] | ten functions, written out for both back ends |
//!
//! Whoever is new here reads [`examples`] first, then [`func`] and [`reg`].
//!
//! # What whoever executes LIR promises
//!
//! 1. Blocks run as written: the operands of an instruction are read, then
//!    it acts, then it writes. An instruction that fails writes nothing.
//! 2. A call ends in one of three ways ([`abi::Status`]). Nobody returns *would
//!    wait* to a caller that used the direct form.
//! 3. When a function waits, its frame holds what the maps of its site name,
//!    and word 1 names the site. At no other time does anyone look into the
//!    frame of a function that somebody else runs, except for its results.
//! 4. A failure of whatever class goes to the handler that the tables say
//!    ([`func`]), and the counts that no handler keeps are given back on the
//!    way.
//! 5. Every `signal_check` is executed and counts one step. At each
//!    suspension both back ends have the same number of steps.
//! 6. The runtime alone delivers a signal to a task that waits. Code does
//!    not ask for one after a call: a suspending call that did not wait was no
//!    suspension point (§11.4(2), §11.5(2)).
//!
//! What a function may do is stated by its [`Signature`](func::Signature):
//! a direct one has no site that waits. `stack_overflow` is raised in the
//! caller, at the site of the call, when the frames of all chains of the task
//! are too many.
//!
//! # How lowering writes the language
//!
//! The order of evaluation (§7.1) is the order of the instructions. What the
//! constructs become:
//!
//! - **A sequence** (`for`) is evaluated once into a register that holds it.
//!   A borrowed parameter or a constant is held as it is; a value of a
//!   variable is retained, so that the body may change the variable.
//! - **A `for` or `while`** has its `signal_check` first in the body, after
//!   the condition or the step (§11.5(2)). A loop that lowering adds has one
//!   too, in the mode that holds signals back. The builder refuses a cycle
//!   without one.
//! - **`catch`** is a handler, one block of code that tests the arms in
//!   order, and a `rethrow` where none matches. It takes faults too where one
//!   of the arms is for them (§9.4(3)).
//! - **`defer`** is code and no instruction. Its expression is copied to each
//!   normal exit, and a cleanup handler has a copy for all others. A `defer`
//!   that may not be reached has a `bool` that says whether it was. One in a
//!   loop appends an entry to a list, which belongs to the outermost loop.
//!   The type of the entries is an enum made for the function: one case for
//!   each `defer`, with those variables of the loops that its expression
//!   reads. Where such a variable goes out of scope, its value is stored into
//!   the entries that were made with it (§9.6(3)). The list is run from its
//!   end. [`examples::close_in_order`] has all of these.
//! - **A `catch` inside a transaction** whose operand can do something that
//!   a rollback takes back (a statement, an event, a job) stands between
//!   `savepoint` and `release_savepoint`, and its handler begins with
//!   `rollback` ([`examples::store_or_skip`]). Around any other operand there
//!   is nothing.
//! - **An updating call** moves the variable's value in and takes the new one
//!   out. It is retained first if, and only if, something can read the old one
//!   after the call has failed or the new one was refused by the refinement
//!   of the variable ([`examples::drain_slowly`]).
//! - **A function used as a value** gets a function of its own whose first
//!   parameter is the function object ([`examples::make_and_call`]).
//! - **A default** of a parameter or a field is code at the call or the
//!   literal, after what is written there (§7.1(2), §7.1(3)).
//!
//! `transaction` and `retry` are natives that call a function value.
//!
//! # Interim readings
//!
//! The specification leaves these open, or can be read in two ways. The code
//! goes by the reading given here until it says more.
//!
//! - *Interim:* if a signal arrives in deferred code that runs because of an
//!   error or a fault, the signal goes on and the other is logged
//!   (`join_failures`, §9.6(5)).
//! - *Interim:* if a deferred expression fails while the body exits normally,
//!   the registrations that are left still run.
//! - *Interim:* the rollback of a savepoint comes before the arms are tested,
//!   though none of them may match.
//! - *Interim:* where a savepoint instruction itself fails, the `catch` that
//!   it belongs to does not take that; the handler around it does. If a
//!   `rollback` fails, the runtime logs the failure that was caught, and that
//!   of the rollback propagates.
//! - *Interim:* a trace has the place at which the failure began, and each
//!   call that was given up on its way.
//! - *Interim:* a direct function cannot yield. A yield that comes due in one
//!   stays owed until the next check of a suspending function
//!   ([`budget`]).
//! - *Interim:* of two entries with equal keys in a map literal the later one
//!   stays.
//!
//! # Changing the instruction set
//!
//! A new instruction is one entry in the list of [`inst`], at its end, and a
//! new [`VERSION`](crate::image::VERSION) of the image. The compiler then
//! names every consumer that has to say what it does with it, since the enum is
//! exhaustive. The same holds for a new kind of type, of operand or of rule.
//!
//! ## Alternatives rejected
//!
//! - **Two lowerings from the checked tree**, one for each back end, as 0.1
//!   had: every rule of the language is written twice, and a difference is
//!   found by a user. LIR has the rules once, and what is left to a back end is
//!   small enough to be compared step by step.
//! - **Cranelift's own form as the common one**: it knows machine words and
//!   nothing of counts, handlers or waits, and it changes with its releases.
//!   An interpreter of it would be slow, and an image would hold code for one
//!   kind of machine.
//! - **A high-level code** that keeps `match`, `catch` and `defer`: smaller,
//!   and each back end would lower them itself.
//! - **Threads or stacks for tasks that wait**, so that no state has to be
//!   named: a stack has room for the deepest call, while the frames of a
//!   waiting request take what they need, and a stack cannot pass from one
//!   back end to the other.
//! - **Instructions that enter and leave a handler**: each protected call
//!   would cost, where nearly none fails.
//! - **A result word that every caller tests for errors as values**: a
//!   failure would need a place in each result, and the pass through a
//!   function that does not handle it would be code. One status and a channel
//!   do for all types.

pub mod abi;
pub mod budget;
pub mod builder;
pub mod examples;
pub mod frame;
pub mod func;
pub mod id;
pub mod inst;
pub(crate) mod limits;
pub mod operand;
pub mod reg;
pub mod rules;
pub mod sets;
pub mod table;
pub mod ty;
pub mod wire;
