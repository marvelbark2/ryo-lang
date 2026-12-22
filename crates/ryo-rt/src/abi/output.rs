//! Writing a value whose form only its owner knows into an encoder's
//! output.
//!
//! An encoder walks a value by its layout and meets, inside a record, an
//! `html` whose module it cannot reach. The value's own header names its
//! descriptor, and the descriptor carries the owner's write hook
//! ([`crate::desc::WriteHook`]). [`NativeCx::write_owned`] calls it.
//!
//! # Why the output moves
//!
//! The hook may call function values (deferred parts of markup are rendered
//! in place, §14.7), and any of them may wait. What waits is a future
//! bounded by the region's lifetime `'r`, which cannot borrow the encoder's
//! buffer. So the [`Output`] is given to the hook and comes back with the
//! step that ends the write.
//!
//! A call that waited is ended by [`NativeCx::resume`] and by nothing else,
//! so the hook must have a context again after a wait. Its future therefore
//! yields a [`WriteNext`]: the rest of the write, to be run with a context.
//! The encoder's side is the same two moves, start and go on:
//!
//! ```text
//! cx.write_owned(value, format, output)  ->  Done(output)
//!                                            NoForm(output)
//!                                            Failed(failure)
//!                                            Waiting(pending)
//! let next = pending.wait().await;       // no context is borrowed here
//! cx.go_on(next)                         ->  the same four answers
//! ```
//!
//! # Counts
//!
//! The write holds one count of the value from its start to its end, across
//! every wait. It is given back when the hook is done, has no form, fails or
//! panics, and when a pending write is dropped. The output comes back in the
//! first two cases only.
//!
//! # Alternatives rejected
//!
//! - **An output trait object** (`Box<dyn Write>`): an allocation for each
//!   write and a dynamic call for each piece of text, for the freedom to
//!   append elsewhere, which moving a byte vector in and out gives already.
//! - **A `bytes::BytesMut`**: a dependency of this crate for one type. A
//!   `Vec<u8>` becomes a `Bytes` without a copy.
//! - **The hook returns its text as a value**: every nested value would be
//!   built in the region and then copied into the output.
//! - **A missing hook as a fault**: the encoder knows better what to say, and
//!   may have another way to write the value.

use core::fmt;
use core::future::{Future, poll_fn};
use core::pin::Pin;
use core::task::Poll;

use super::native::{Failure, Fault, NativeCx, caught};
use super::sig::CallTypes;
use super::val::Owned;
use crate::desc::Format;

/// The bytes an encoder has written so far, to which a write hook appends.
/// Made from the encoder's buffer and turned back into it without a copy.
#[derive(Default)]
pub struct Output {
    bytes: Vec<u8>,
}

impl Output {
    /// An empty output.
    pub fn new() -> Output {
        Output::default()
    }

    /// Appends text.
    #[inline]
    pub fn push_str(&mut self, s: &str) {
        self.bytes.extend_from_slice(s.as_bytes());
    }

    /// Appends bytes.
    #[inline]
    pub fn push_bytes(&mut self, b: &[u8]) {
        self.bytes.extend_from_slice(b);
    }

    /// Makes room for `more` bytes.
    pub fn reserve(&mut self, more: usize) {
        self.bytes.reserve(more);
    }

    /// The number of bytes written.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Whether nothing is written.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// What is written.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The buffer.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

impl From<Vec<u8>> for Output {
    /// An output that appends to `bytes`.
    fn from(bytes: Vec<u8>) -> Output {
        Output { bytes }
    }
}

/// The length only: an output can hold what must not reach a log.
impl fmt::Debug for Output {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Output({} bytes)", self.len())
    }
}

/// How far a write has come: what a [`crate::desc::WriteHook`] answers, and
/// what the encoder receives from [`NativeCx::write_owned`] and
/// [`NativeCx::go_on`].
#[derive(Debug)]
pub enum WriteStep<'r> {
    /// The value's whole encoded form is appended.
    Done(Output),
    /// The type has no hook, or no form in this format: the output is as it
    /// was given.
    NoForm(Output),
    /// The write failed, and what was appended is dropped with the output.
    Failed(Failure<'r>),
    /// The write would wait.
    Waiting(PendingWrite<'r>),
}

impl<'r> WriteStep<'r> {
    /// A write that waits on `future`, which yields the rest of the write.
    /// The future holds what the rest needs: the output, the count of the
    /// value, a [`super::PendingCall`] to await.
    pub fn wait(future: impl Future<Output = WriteNext<'r>> + 'r) -> WriteStep<'r> {
        WriteStep::Waiting(PendingWrite {
            future: Box::pin(future),
        })
    }
}

/// The rest of a write that waited: a step to run with a context
/// ([`NativeCx::go_on`]). It may wait again.
pub struct WriteNext<'r> {
    step: Step<'r>,
}

type Step<'r> = Box<dyn FnOnce(&mut NativeCx<'_, 'r>) -> WriteStep<'r> + 'r>;

impl<'r> WriteNext<'r> {
    /// The step `f`.
    pub fn new(f: impl FnOnce(&mut NativeCx<'_, 'r>) -> WriteStep<'r> + 'r) -> WriteNext<'r> {
        WriteNext { step: Box::new(f) }
    }
}

impl fmt::Debug for WriteNext<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WriteNext(..)")
    }
}

/// A write that would wait. Dropping it ends the write: the count of the
/// value and the output go with it.
pub struct PendingWrite<'r> {
    future: Pin<Box<dyn Future<Output = WriteNext<'r>> + 'r>>,
}

impl<'r> PendingWrite<'r> {
    /// Waits; [`NativeCx::go_on`] then runs the rest. A panic while waiting
    /// becomes a rest that fails with the fault `internal`.
    pub async fn wait(self) -> WriteNext<'r> {
        let mut future = Some(self.future);
        poll_fn(move |task| {
            let Some(waiting) = future.as_mut() else {
                unreachable!("a future polled after it was ready")
            };
            match caught(|| waiting.as_mut().poll(task)) {
                Ok(Poll::Pending) => Poll::Pending,
                Ok(Poll::Ready(next)) => Poll::Ready(next),
                Err(fault) => {
                    // What it held is given back now, inside the guard.
                    let _ = caught(|| drop(future.take()));
                    Poll::Ready(WriteNext::new(move |_| {
                        WriteStep::Failed(Failure::Fault(fault))
                    }))
                }
            }
        })
        .await
    }
}

impl fmt::Debug for PendingWrite<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PendingWrite(..)")
    }
}

impl<'r> NativeCx<'_, 'r> {
    /// Starts writing `value` in `format` to `output` by the write hook of
    /// its descriptor ([`crate::desc::OwnerHooks::with_write`]). A type
    /// without one is [`WriteStep::NoForm`].
    ///
    /// The hook runs in a context of its own over this one's host: it sees
    /// no types of the running call, and leaves nothing in its channel: one
    /// that goes on while leaving a failure or a future there ends with the
    /// fault `internal`. No panic leaves this call, neither one of the hook
    /// nor one of a resource closed because the write gives up what it held:
    /// it is the fault `internal`, unless the hook had already failed, whose
    /// failure then stands.
    pub fn write_owned(
        &mut self,
        value: Owned<'r>,
        format: Format,
        output: Output,
    ) -> WriteStep<'r> {
        match value.val().desc().hooks().and_then(|h| h.write) {
            Some(hook) => self.write_step(|cx| hook(cx, value, format, output)),
            // The value may be the last to hold a handle, whose `close` can
            // panic.
            None => match caught(|| drop(value)) {
                Ok(()) => WriteStep::NoForm(output),
                Err(fault) => WriteStep::Failed(Failure::Fault(fault)),
            },
        }
    }

    /// Goes on with a write that waited.
    pub fn go_on(&mut self, next: WriteNext<'r>) -> WriteStep<'r> {
        self.write_step(next.step)
    }

    /// Runs one step of a write.
    fn write_step(
        &mut self,
        step: impl FnOnce(&mut NativeCx<'_, 'r>) -> WriteStep<'r>,
    ) -> WriteStep<'r> {
        let mut cx = self.inner(CallTypes::NONE);
        // What is given up here can hold the last count of a handle, whose
        // `close` can panic: a refused step, and what the hook left in the
        // channel. Both go inside the guard.
        let ended = caught(|| match step(&mut cx) {
            WriteStep::Failed(f) => WriteStep::Failed(f),
            step if cx.channel.is_empty() => step,
            refused => {
                drop(refused);
                WriteStep::Failed(Failure::Fault(Fault::internal(
                    "a write went on while leaving a failure or a future in its context",
                )))
            }
        });
        if !cx.channel.is_empty() {
            let _ = caught(|| drop(cx.channel.take_failure()));
            let _ = caught(|| drop(cx.channel.take_pending()));
        }
        ended.unwrap_or_else(|fault| WriteStep::Failed(Failure::Fault(fault)))
    }
}
