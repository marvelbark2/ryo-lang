//! A host for tests of native functions and layouts.
//!
//! [`TestArena`] stands in for a region: it allocates each object as its
//! own zeroed block and frees every block when it is dropped. It never
//! frees an object earlier, so a count that reaches zero is harmless. The
//! region allocator of T-RT-02 is the real host; this one exists so that
//! natives and layouts can be tested without it.

use core::cell::RefCell;
use core::fmt;
use core::ptr::NonNull;
use std::panic::{self, AssertUnwindSafe};

use super::native::{
    Channel, Failure, Fault, FaultKind, Host, NativeFuture, Results, Status, Value, function_type,
};
use super::val::Val;
use crate::desc::{DescTable, TypeDesc};
use crate::layout::{HEADER_SIZE, OBJECT_ALIGN, ObjHeader, Word};

/// The memory of a [`TestHost`]: a list of blocks freed together.
#[derive(Default)]
pub struct TestArena {
    blocks: RefCell<Vec<*mut [u64]>>,
}

impl TestArena {
    /// An empty arena.
    pub fn new() -> TestArena {
        TestArena::default()
    }

    /// A host that allocates in this arena, for the descriptors `descs`.
    /// Its values live as long as the borrow of the arena.
    pub fn host<'r>(&'r self, descs: &'r DescTable) -> TestHost<'r> {
        TestHost {
            arena: self,
            descs,
            call: None,
        }
    }

    /// The number of objects allocated so far.
    pub fn objects(&self) -> usize {
        self.blocks.borrow().len()
    }
}

impl Drop for TestArena {
    fn drop(&mut self) {
        for raw in self.blocks.get_mut().drain(..) {
            // SAFETY: every block was made by `Box::into_raw` in
            // `TestHost::alloc` and is freed once, here; no value of it
            // outlives the arena's borrow.
            drop(unsafe { Box::from_raw(raw) });
        }
    }
}

impl fmt::Debug for TestArena {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestArena")
            .field("objects", &self.objects())
            .finish()
    }
}

/// How a [`TestCall`] answers a call of a function value. It is typed, so
/// safe code cannot hand the caller a word that is not a value: the
/// [`TestHost`] writes a [`TestReply::Done`] value through [`Results`],
/// checked against the result type of the function's type, exactly as a
/// native's result is checked.
pub enum TestReply<'r> {
    /// The call finished with this value ([`Value::Void`] for `void`).
    Done(Value<'r>),
    /// The call failed.
    Failed(Failure<'r>),
    /// The call would wait on this future.
    Waiting(NativeFuture<'r>),
}

impl fmt::Debug for TestReply<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TestReply::Done(v) => f.debug_tuple("Done").field(v).finish(),
            TestReply::Failed(x) => f.debug_tuple("Failed").field(x).finish(),
            TestReply::Waiting(_) => f.write_str("Waiting(..)"),
        }
    }
}

/// What a [`TestHost`] does when a native calls a function value: it is
/// given the closure and its argument words (each parameter's slot words,
/// in order) and answers with a [`TestReply`].
pub type TestCall<'r> = Box<dyn FnMut(Val<'_>, &[Word]) -> TestReply<'r> + 'r>;

/// A [`Host`] over a [`TestArena`].
pub struct TestHost<'r> {
    arena: &'r TestArena,
    descs: &'r DescTable,
    call: Option<TestCall<'r>>,
}

impl<'r> TestHost<'r> {
    /// Answers [`Host::call`] with `call`. Without one, a call fails with
    /// the fault `internal`.
    ///
    /// The host checks what `call` answers: a value that the function's
    /// result type does not accept, a panic, a callee that is not a
    /// closure, or argument or result words of the wrong number become the
    /// fault `internal`. A call made from inside `call` (through another
    /// context over the same host) is not possible: the host is borrowed.
    pub fn with_call(mut self, call: TestCall<'r>) -> TestHost<'r> {
        self.call = Some(call);
        self
    }
}

fn internal<'r>(channel: &mut Channel<'r>, message: String) -> Status {
    channel.fail(Failure::Fault(Fault::new(FaultKind::Internal, message)))
}

impl fmt::Debug for TestHost<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestHost")
            .field("arena", self.arena)
            .field("descs", &self.descs.len())
            .finish_non_exhaustive()
    }
}

// SAFETY: `alloc`: every object is a fresh, zeroed, 8-aligned block of the
// size asked for, with its header written, and it is freed only when the
// arena is dropped, which the borrow `'r` prevents while any value of it
// lives. `call`: the words a call leaves in `out` are written only through
// `Results` expecting the result type of the closure's function type, so a
// scalar is a valid value of its slot and a reference is the count of an
// `Owned<'r>` (a live object of a region outliving 'r, obtainable in safe
// code only by taking a count) whose type that result type accepts; a
// status other than `Done` leaves exactly a failure or a future in
// `channel`, and `Done` leaves it empty with the result complete.
unsafe impl<'r> Host<'r> for TestHost<'r> {
    fn descs(&self) -> &'r DescTable {
        self.descs
    }

    fn alloc(&mut self, desc: &'r TypeDesc, size: usize) -> NonNull<ObjHeader> {
        assert!(size >= HEADER_SIZE && size.is_multiple_of(OBJECT_ALIGN));
        let raw: *mut [u64] = Box::into_raw(vec![0u64; size / 8].into_boxed_slice());
        let ptr = raw.cast::<ObjHeader>();
        // SAFETY: the block is at least 16 bytes, 8-aligned (`u64`), and
        // nothing else refers to it.
        unsafe { ptr.write(ObjHeader::new(desc, 0)) };
        self.arena.blocks.borrow_mut().push(raw);
        NonNull::new(ptr).expect("a box is never null")
    }

    unsafe fn call(
        &mut self,
        function: Val<'_>,
        args: &[Word],
        out: &mut [Word],
        channel: &mut Channel<'r>,
    ) -> Status {
        let descs = self.descs;
        let Some(ty) = function_type(descs, function.desc()) else {
            return internal(
                channel,
                format!(
                    "a call of a `{}`, which is not a closure",
                    function.desc().name()
                ),
            );
        };
        let (arg_words, shape, result_type) = ty;
        if args.len() != arg_words || out.len() != shape.words() as usize {
            return internal(
                channel,
                format!(
                    "a call of `{}` with {} argument and {} result words",
                    function.desc().name(),
                    args.len(),
                    out.len()
                ),
            );
        }
        let Some(call) = self.call.as_mut() else {
            return internal(channel, "the test host cannot call functions".to_owned());
        };
        let reply = match panic::catch_unwind(AssertUnwindSafe(|| call(function, args))) {
            Ok(reply) => reply,
            Err(_) => return internal(channel, "a test callee panicked".to_owned()),
        };
        match reply {
            TestReply::Done(v) => {
                let mut results = Results::new(out, shape);
                if let Some(t) = result_type {
                    results = results.expecting(descs, t);
                }
                match results.put_value(v) {
                    Ok(()) if results.is_complete() => Status::Done,
                    Ok(()) => internal(
                        channel,
                        "a test callee finished without its result".to_owned(),
                    ),
                    Err(e) => {
                        internal(channel, format!("a test callee's result does not fit: {e}"))
                    }
                }
            }
            TestReply::Failed(f) => channel.fail(f),
            TestReply::Waiting(future) => channel.wait(future),
        }
    }
}
