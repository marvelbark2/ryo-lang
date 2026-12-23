//! The held contexts of a turn (§11.3(1), §12.7).

use core::cell::{Cell, RefCell};
use core::fmt;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};
use std::rc::Rc;

use smallvec::SmallVec;

use super::Task;
use super::ready::Waiting;
use crate::abi::{Failure, Fault, Value};
use crate::signal::node::Node;

/// A table of held contexts, by the context's number in the image.
#[derive(Default)]
pub(crate) struct Table<'r> {
    slots: RefCell<Vec<Slot<'r>>>,
    /// Numbers each computation, so that a mark forgets the one it saw.
    next: Cell<u64>,
}

#[derive(Default)]
enum Slot<'r> {
    #[default]
    Nothing,
    Computing {
        stamp: u64,
        by: Rc<Node>,
        waiting: Waiting,
    },
    Held {
        stamp: u64,
        outcome: Outcome<'r>,
    },
}

/// The outcome of a context: never a signal.
type Outcome<'r> = Result<Value<'r>, Kept<'r>>;

/// A failure that is held: an error, as a count of the same object, or a
/// fault (*interim*).
enum Kept<'r> {
    Error(crate::abi::Owned<'r>),
    Fault(Fault),
}

impl<'r> Table<'r> {
    /// A table that holds `values`.
    pub(crate) fn of(values: Vec<(u32, Value<'r>)>) -> Table<'r> {
        let table = Table::default();
        for (number, value) in values {
            table.set(
                number,
                Slot::Held {
                    stamp: 0,
                    outcome: Ok(value),
                },
            );
        }
        table
    }

    /// A copy of what is held now. What is being computed is not in it.
    pub(crate) fn copy(&self) -> Table<'r> {
        let slots = self.slots.borrow();
        let copied = slots.iter().map(|slot| match slot {
            Slot::Held { outcome, .. } => Slot::Held {
                stamp: 0,
                outcome: match outcome {
                    Ok(v) => Ok(super::another(v)),
                    Err(Kept::Error(e)) => Err(Kept::Error(e.clone())),
                    Err(Kept::Fault(f)) => Err(Kept::Fault(f.clone())),
                },
            },
            _ => Slot::Nothing,
        });
        Table {
            slots: RefCell::new(copied.collect()),
            next: Cell::new(0),
        }
    }

    fn set(&self, number: u32, slot: Slot<'r>) -> Slot<'r> {
        let mut slots = self.slots.borrow_mut();
        let at = number as usize;
        if slots.len() <= at {
            slots.resize_with(at + 1, Slot::default);
        }
        std::mem::replace(&mut slots[at], slot)
    }

    /// Ends the computation `stamp` with `slot`, and wakes those who wait.
    fn end(&self, number: u32, stamp: u64, slot: Slot<'r>) -> bool {
        let computing = matches!(
            self.slots.borrow().get(number as usize),
            Some(Slot::Computing { stamp: s, .. }) if *s == stamp
        );
        if computing && let Slot::Computing { mut waiting, .. } = self.set(number, slot) {
            for waker in waiting.take() {
                waker.wake();
            }
        }
        computing
    }

    /// Forgets the outcome of the computation `stamp`, and gives it back:
    /// dropping it can close a handle.
    pub(crate) fn forget(&self, number: u32, stamp: u64) -> impl Sized + use<'r> {
        let held = matches!(
            self.slots.borrow().get(number as usize),
            Some(Slot::Held { stamp: s, .. }) if *s == stamp
        );
        held.then(|| self.set(number, Slot::Nothing))
    }
}

/// The answer to a task that reads a context ([`Task::read_context`]).
#[derive(Debug)]
pub enum ReadContext<'r> {
    /// Here it is: its value, or the failure that computing it ended with.
    Here(Result<Value<'r>, Failure<'r>>),
    /// Nobody has it: the reader computes it, and reports how that ended
    /// ([`Computing::report`]).
    Compute(Computing<'r>),
    /// Another task computes it. The reader waits for the future and asks
    /// again; if the computation was stopped it is told to compute.
    Wait(ContextReady<'r>),
}

/// The right and the duty to compute a context. If it is dropped, as with a
/// task that ends, nothing is held, and one of those who wait computes.
pub struct Computing<'r> {
    table: Rc<Table<'r>>,
    number: u32,
    stamp: u64,
    task: Task<'r>,
}

impl<'r> Computing<'r> {
    /// The context's number.
    pub fn number(&self) -> u32 {
        self.number
    }

    /// Holds the outcome for the rest of the turn: the value, an error (the
    /// same object at each read) or a fault (*interim*). A computation that a
    /// signal stopped leaves nothing.
    pub fn report(self, outcome: Result<&Value<'r>, &Failure<'r>>) {
        let outcome = match outcome {
            Ok(v) => Ok(super::another(v)),
            Err(Failure::Error(e)) => Err(Kept::Error(e.clone())),
            Err(Failure::Fault(f)) => Err(Kept::Fault(f.clone())),
            Err(Failure::Signal(_)) => return,
        };
        let stamp = self.stamp;
        if self
            .table
            .end(self.number, stamp, Slot::Held { stamp, outcome })
        {
            self.task.has_computed(&self.table, self.number, stamp);
        }
    }
}

impl Drop for Computing<'_> {
    fn drop(&mut self) {
        // Nothing to end if it was reported.
        self.table.end(self.number, self.stamp, Slot::Nothing);
    }
}

impl fmt::Debug for Computing<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Computing").field(&self.number).finish()
    }
}

/// Ends when a context is no longer being computed ([`ReadContext::Wait`]).
#[must_use = "a future does nothing unless it is polled"]
pub struct ContextReady<'r> {
    table: Rc<Table<'r>>,
    number: u32,
    stamp: u64,
    /// Its place among those who wait for the computation.
    place: Option<u64>,
}

impl Future for ContextReady<'_> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        let mut slots = this.table.slots.borrow_mut();
        match slots.get_mut(this.number as usize) {
            Some(Slot::Computing { stamp, waiting, .. }) if *stamp == this.stamp => {
                waiting.enter(&mut this.place, cx.waker());
                Poll::Pending
            }
            _ => Poll::Ready(()),
        }
    }
}

impl Drop for ContextReady<'_> {
    fn drop(&mut self) {
        let mut slots = self.table.slots.borrow_mut();
        if let Some(Slot::Computing { stamp, waiting, .. }) = slots.get_mut(self.number as usize)
            && *stamp == self.stamp
        {
            waiting.leave(self.place);
        }
    }
}

impl fmt::Debug for ContextReady<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ContextReady").field(&self.number).finish()
    }
}

/// The tables of a task: the one that it began with or got when it went over
/// to another turn, and over it those of the scopes that have not ended.
pub(crate) struct Tables<'r> {
    under: Rc<Table<'r>>,
    scopes: SmallVec<[(u64, Rc<Table<'r>>); 1]>,
    next: u64,
}

impl<'r> Tables<'r> {
    pub(crate) fn new(under: Rc<Table<'r>>) -> Tables<'r> {
        Tables {
            under,
            scopes: SmallVec::new(),
            next: 0,
        }
    }

    /// The one that the task reads.
    pub(crate) fn now(&self) -> Rc<Table<'r>> {
        let last = self.scopes.last();
        last.map_or(&self.under, |(_, table)| table).clone()
    }

    /// Puts an empty one in place of all, and gives them back. A scope that
    /// began before ends without a trace: what it stood over is not held any
    /// more.
    pub(crate) fn start_anew(&mut self) -> Tables<'r> {
        let anew = Tables {
            next: self.next,
            ..Tables::new(Rc::default())
        };
        std::mem::replace(self, anew)
    }

    fn begin(&mut self, table: Table<'r>) -> u64 {
        let id = self.next;
        self.next += 1;
        self.scopes.push((id, Rc::new(table)));
        id
    }

    fn end(&mut self, id: u64) -> Option<Rc<Table<'r>>> {
        let at = self.scopes.iter().rposition(|&(s, _)| s == id)?;
        Some(self.scopes.remove(at).1)
    }
}

/// While it lives, its task reads another table ([`Task::with_contexts`]).
/// Dropping it ends that: the task reads the one before again, or, if it has
/// gone over to another turn meanwhile, goes on with what that one holds.
pub struct ContextScope<'r> {
    task: Task<'r>,
    id: u64,
}

impl Drop for ContextScope<'_> {
    fn drop(&mut self) {
        let table = self.task.0.contexts.borrow_mut().end(self.id);
        // Outside the borrow: giving a value back can close a handle.
        self.task.0.drive.drop_logged(table);
    }
}

impl fmt::Debug for ContextScope<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ContextScope(..)")
    }
}

impl<'r> Task<'r> {
    /// Reads the context of number `number` of the turn's table (§11.3(1)).
    /// A task that reads a context which it is computing itself, or whose
    /// parent is, gets the fault `internal`: it would wait for itself.
    pub fn read_context(&self, number: u32) -> ReadContext<'r> {
        let table = self.0.contexts.borrow().now();
        let slots = table.slots.borrow();
        match slots.get(number as usize) {
            Some(Slot::Held { outcome, .. }) => ReadContext::Here(match outcome {
                Ok(v) => Ok(super::another(v)),
                Err(Kept::Error(e)) => Err(Failure::Error(e.clone())),
                Err(Kept::Fault(f)) => Err(Failure::Fault(f.clone())),
            }),
            Some(Slot::Computing { stamp, by, .. }) => {
                let stamp = *stamp;
                if self.0.node.is_at_or_below(by) {
                    return ReadContext::Here(Err(Failure::Fault(Fault::internal(
                        "a context is read while it is computed for the same reader",
                    ))));
                }
                drop(slots);
                ReadContext::Wait(ContextReady {
                    table,
                    number,
                    stamp,
                    place: None,
                })
            }
            Some(Slot::Nothing) | None => {
                drop(slots);
                let stamp = table.next.get() + 1;
                table.next.set(stamp);
                table.set(
                    number,
                    Slot::Computing {
                        stamp,
                        by: self.0.node.clone(),
                        waiting: Waiting::default(),
                    },
                );
                ReadContext::Compute(Computing {
                    table,
                    number,
                    stamp,
                    task: self.clone(),
                })
            }
        }
    }

    /// Gives the task a fresh table that holds `values` until the scope is
    /// dropped, as `with_context` does. Children started meanwhile read it
    /// too. Of several scopes the one that began last counts.
    pub fn with_contexts(&self, values: Vec<(u32, Value<'r>)>) -> ContextScope<'r> {
        ContextScope {
            id: self.0.contexts.borrow_mut().begin(Table::of(values)),
            task: self.clone(),
        }
    }
}
