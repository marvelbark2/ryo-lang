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
//! | [`examples`] | ten functions, each with what both back ends make of it |
//!
//! Whoever is new here reads [`examples`] first, then [`func`] and [`reg`].
//!
//! # What whoever executes LIR promises
//!
//! 1. Blocks run as written: the operands of an instruction are read, then
//!    it acts, then it writes. An instruction that fails writes nothing, and
//!    one that updates a register and fails leaves its object as it was
//!    ([`inst`]).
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
//!    not ask for one after a call: one that could wait and did not was no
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
//! - **`defer`** is code and no instruction. Its expression stands there at
//!   most twice, however many exits there are: once for those without a
//!   failure, and once in a cleanup handler for the others. A `defer` that is
//!   a statement of the outermost block is code over the registers of the
//!   function. Any other one may be reached many times or never. It appends
//!   an entry to a list, which is made, with its handler, before the
//!   statement of the outermost block, or before its value, in which the
//!   `defer` stands. The type of the entries is an enum made for that
//!   statement: one case for each `defer` in it, with those names of the
//!   statement that its expression reads. A name that never changes gives its
//!   value. A `var` has a list of its own, with an item for each run of its
//!   scope, and gives the place of the item: the value is stored there where
//!   the scope ends, whatever ends it (§9.6(3)), and deferred code that
//!   changes it puts it back. The list of entries is run from its end. If a
//!   deferred expression fails while the body exits normally, the exit goes
//!   on with that failure, and what is still registered runs (§9.6(1),
//!   §9.6(5)). [`crate::lower::fail`] writes this.
//!   [`examples::close_in_order`] has the copies, the handlers and a list,
//!   and says where it is written in another way.
//! - **A `catch` inside a transaction** whose operand can do something that
//!   a rollback takes back (a statement, an event, a job) stands between
//!   `savepoint` and `release_savepoint`, and its handler begins with
//!   `rollback` ([`examples::store_or_skip`]). Around any other operand there
//!   is nothing.
//! - **An updating call** moves the variable's value in and takes the new one
//!   out. It is retained first if, and only if, something can read the old one
//!   after the call has failed or the new one was refused by the refinement
//!   of the variable ([`examples::drain_slowly`]).
//! - **An updating call on a field or an element** (`cart.lines.push(x)`)
//!   does the same with the place in the role of the variable. `exchange`
//!   takes the value out and leaves an empty one of its type, a constant;
//!   the call is given the value, with the only count; and `store` puts the
//!   new one back. So nothing is copied, however often the call is made. But
//!   if the call fails, the place is left with the empty value. Where
//!   something can read the place after a failure of the call or of the
//!   refinement, the value is read with `field_get` or `list_get` and
//!   retained instead, and only `store` changes the place. The builder cannot
//!   tell a wrong choice from a right one: it knows no difference between an
//!   empty list that was meant and one that was left behind.
//! - **An assignment through a path** is one `store`. An entry of a map can
//!   only be the end of a path: what `m[k]` gives may be null (§7.6(5)), so
//!   nothing goes on from there.
//! - **Text with holes** is one `text_build`, which takes a `Path`, a `Url`
//!   and every other opaque type with a text form too. A literal of the type
//!   `Path` or `Url` that has holes (§13.5(2), §13.5(4)) is no text that is
//!   then read: how a value is encoded depends on the place of its hole. It
//!   is a call of a native of whoever owns these types, given a constant list
//!   of the pieces between the holes and a list of the texts of the values.
//!   Without holes it is a constant.
//! - **`b[i]` and `b[a..b]`** of a list and of `bytes` are instructions
//!   (§7.6(4), §7.6(6)). A `str` has no index.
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
//! - *Interim:* if deferred code runs because something failed, and a signal
//!   arrives in it, the signal goes on and the failure is logged
//!   (`join_failures`, §9.6(5)).
//! - *Interim:* the rollback of a savepoint comes before the arms are tested,
//!   though none of them may match.
//! - *Interim:* where a savepoint instruction itself fails, the `catch` that
//!   it belongs to does not take that; the handler around it does. If a
//!   `rollback` fails, the runtime logs the failure that was caught, and that
//!   of the rollback propagates.
//! - *Interim:* a trace has the place at which the failure began, and each
//!   call that was given up on its way.
//! - *Interim:* a direct function cannot yield. A yield that comes due in one
//!   stays owed, and the first check after it in a function that can wait
//!   pays it ([`budget`]).
//! - *Interim:* if two keys of a map literal are equal, the entry written
//!   later stays.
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
mod open;
pub mod operand;
pub mod reg;
pub mod rules;
mod same;
pub mod sets;
pub mod table;
pub mod ty;
pub mod wire;
