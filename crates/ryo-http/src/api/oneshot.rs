//! A single-value channel for one worker thread (D5: nothing here is
//! `Send`), used to report a response's delivery and an upgrade's
//! completion back to the handler.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

struct Slot<T> {
    value: RefCell<Option<T>>,
    sender_gone: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

pub(crate) struct Sender<T> {
    slot: Rc<Slot<T>>,
}

pub(crate) struct Receiver<T> {
    slot: Rc<Slot<T>>,
}

pub(crate) fn channel<T>() -> (Sender<T>, Receiver<T>) {
    let slot = Rc::new(Slot {
        value: RefCell::new(None),
        sender_gone: Cell::new(false),
        waker: RefCell::new(None),
    });
    (Sender { slot: slot.clone() }, Receiver { slot })
}

impl<T> Sender<T> {
    /// Delivers the value and wakes the receiver.
    pub(crate) fn send(self, value: T) {
        *self.slot.value.borrow_mut() = Some(value);
        // `Drop` marks the sender gone and wakes the receiver.
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        self.slot.sender_gone.set(true);
        let waker = self.slot.waker.borrow_mut().take();
        if let Some(w) = waker {
            w.wake();
        }
    }
}

impl<T> Receiver<T> {
    /// `Ready(Some(v))` once sent, `Ready(None)` if the sender was dropped
    /// without sending.
    pub(crate) fn poll_recv(&mut self, cx: &mut Context<'_>) -> Poll<Option<T>> {
        if let Some(v) = self.slot.value.borrow_mut().take() {
            return Poll::Ready(Some(v));
        }
        if self.slot.sender_gone.get() {
            return Poll::Ready(None);
        }
        let mut w = self.slot.waker.borrow_mut();
        let displaced = if w.as_ref().is_some_and(|old| old.will_wake(cx.waker())) {
            None
        } else {
            w.replace(cx.waker().clone())
        };
        drop(w);
        // Dropped after the borrow: dropping a waker can drop a task.
        drop(displaced);
        Poll::Pending
    }
}
