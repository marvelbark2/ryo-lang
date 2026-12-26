//! What a stream's object and a sink's object hold: values of the region,
//! whose lifetime is taken away here and given back here, and nowhere else.
//!
//! A [`Resource`] is `'static`, and the state of a stream is not. This module
//! is the one that knows. It hands out no state and no sender but with the
//! lifetime of a count of the object that has them.

use core::cell::RefCell;
use core::ptr;

use super::node::Unread;
use super::pipe::Sender;
use super::{DropsAll, Task, internal};
use crate::abi::{Fault, Owned, Val};
use crate::desc::TypeDesc;
use crate::handle::{self, Resource};
use crate::region::{Region, RegionHost};

/// The resource of a stream: what is still to be read. It is never seen
/// outside with this lifetime.
struct Stream {
    unread: Option<Unread<'static>>,
    /// Where its region is.
    region: *const Region,
}

impl Resource for Stream {
    /// Nobody has read it: the block, its captures and the sources go.
    fn close(self: Box<Self>) {
        if let Some(unread) = self.unread {
            close_all(self.region, unread);
        }
    }
}

/// A stream that is being closed.
struct Closing {
    region: *const Region,
    /// Those of the same region whose last count went with what it held.
    next: Vec<Unread<'static>>,
}

thread_local! {
    /// The streams that are being closed, each inside the one before it.
    static CLOSING: RefCell<Vec<Closing>> = const { RefCell::new(Vec::new()) };
}

/// Takes the last entry of the list out when the closing is over, however that
/// ends, so that nothing stays there which the region would not outlive.
struct Listed;

impl Drop for Listed {
    fn drop(&mut self) {
        // Dropped outside the borrow, though nothing is left in it.
        let last = CLOSING.try_with(|closing| closing.borrow_mut().pop());
        drop(last);
    }
}

/// Drops `unread`, and then whatever streams are closed by that.
///
/// A block can have captured a stream, whose block has captured one, and so on
/// without a bound: one closed inside the other, they would need a stack as deep
/// as that. So the first of them closes the others, one after the other, and one
/// that is closed inside it is only put on its list. Those of another region it
/// leaves alone, since that may end before this is done; its own is there until
/// this returns, as whoever closes a stream has it. So no lifetime that `stream`
/// took away is over before the state is dropped.
///
/// One that panics keeps none of the others from being closed.
fn close_all(region: *const Region, unread: Unread<'static>) {
    let mut unread = Some(unread);
    // A thread that ends may have no list any more. It has no more than its
    // stack then.
    let left_to_another = CLOSING.try_with(|closing| {
        let closing = &mut *closing.borrow_mut();
        match closing.last_mut() {
            Some(last) if ptr::eq(last.region, region) => last.next.extend(unread.take()),
            _ => closing.push(Closing {
                region,
                next: Vec::new(),
            }),
        }
        unread.is_none()
    });
    if left_to_another == Ok(true) {
        return;
    }
    let listed = Listed;
    let mut drops = DropsAll::default();
    while let Some(one) = unread.take() {
        drops.drop(one);
        let next = CLOSING.try_with(|c| c.borrow_mut().last_mut()?.next.pop());
        unread = next.ok().flatten();
    }
    drop(listed);
    drops.end();
}

/// The resource of a sink, while its block runs.
struct Sink(Sender<'static>);

impl Resource for Sink {
    fn close(self: Box<Self>) {}
}

fn no_object(e: handle::HandleError) -> Fault {
    internal(format!("a stream cannot have the type it is given: {e}"))
}

/// An object of the type `ty`, in the region of `task`, that holds `unread`.
pub(super) fn stream<'r>(
    task: &Task<'r>,
    ty: &'r TypeDesc,
    unread: Unread<'r>,
) -> Result<Owned<'r>, Fault> {
    // SAFETY: only the lifetime changes. `'r` is that of the region of `task`,
    // since a `Task` can neither shorten nor stretch it: whatever has it is a
    // count in that region, or lives longer than that. The state goes into the
    // table of the same region, which closes what is left there before it gives
    // its memory back, so it is dropped while every count in it is still one of
    // a live object: by `close_all`, either at once, or, if it is closed while
    // that closes another of the same region, before that call returns, further
    // up the stack, to somebody who has the region still; `Listed` holds that
    // for a call that unwinds. Before that it leaves the table only by `take`,
    // with the lifetime of a count of the object. No object outlives its
    // region, and so no count of it does, whichever turn holds that; the
    // lifetime that `take` gives is therefore no longer than the one taken away
    // here.
    let unread = unsafe { core::mem::transmute::<Unread<'r>, Unread<'static>>(unread) };
    let host = RegionHost::new(task.region(), task.descs());
    let state = Stream {
        unread: Some(unread),
        region: task.region(),
    };
    handle::new_object(&host, ty, Box::new(state)).map_err(no_object)
}

/// Runs `f` with what the stream `v` still has to be read, if it has.
pub(super) fn look<T>(v: Val<'_>, f: impl FnOnce(&Unread<'_>) -> T) -> Option<T> {
    handle::with_resource(v, |s: &mut Stream| s.unread.as_ref().map(f)).flatten()
}

/// Takes out what the stream has to be read, and closes it. None if it was
/// read or passed on before, or is no stream.
pub(super) fn take<'r>(stream: &Owned<'r>) -> Option<Unread<'r>> {
    let unread = handle::with_resource(stream.val(), |s: &mut Stream| s.unread.take()).flatten()?;
    handle::close(stream.val());
    // An `Unread` may be used for a shorter lifetime than its own, which the
    // compiler checks here.
    Some(unread)
}

/// An object of the type `ty`, in the region of `task`, that holds `sender`.
pub(super) fn sink<'r>(
    task: &Task<'r>,
    ty: &'r TypeDesc,
    sender: Sender<'r>,
) -> Result<Owned<'r>, Fault> {
    // SAFETY: as in `stream`. What the sender leads to are values of the region
    // of the turn that reads, which is the one of `task`: a producer runs as a
    // continuation turn of its reader.
    let sender = unsafe { core::mem::transmute::<Sender<'r>, Sender<'static>>(sender) };
    let host = RegionHost::new(task.region(), task.descs());
    handle::new_object(&host, ty, Box::new(Sink(sender))).map_err(no_object)
}

/// The sender that the sink holds, while its block runs.
pub(super) fn sender<'r>(sink: &Owned<'r>) -> Option<Sender<'r>> {
    let sender = handle::with_resource(sink.val(), |s: &mut Sink| s.0.clone())?;
    // SAFETY: only the lifetime changes. The region of the sink outlives `'r`,
    // and so does everything that the sender leads to. `'r` can be shorter than
    // the lifetime taken away in `sink`, in a turn inside the producer's; then
    // no value of `'r` may be stored through the sender. The one way in is
    // `Sending::at_once`, which each item goes through before it is handed over
    // or queued. It compares the region of the task that sends with the
    // reader's, and goes on with a copy made there if they differ. What a sender
    // gives back is a signal or a fault, never a value of the reader's region.
    Some(unsafe { core::mem::transmute::<Sender<'static>, Sender<'r>>(sender) })
}

/// Closes the sink: its block has ended.
pub(super) fn close(sink: &Owned<'_>) {
    handle::close(sink.val());
}
