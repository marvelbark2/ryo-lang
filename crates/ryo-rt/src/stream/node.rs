//! What there is to be read: producers and sources, and the streams made of
//! them that need no turn of their own.

use core::task::{Context, Poll};

use super::turn::{Running, Work};
use super::{DropsAll, ItemType, Read, Source, Task, caught, drop_logged, internal};
use crate::abi::{Failure, Fault, FaultKind};

/// How many streams deep one may be made of others: `map`, `filter`, `take`
/// and `merge` add one each (*interim*).
pub const MAX_DEPTH: u32 = 1_000;

/// What the object of a stream holds until somebody reads or passes it on.
pub(super) struct Unread<'r> {
    pub(super) node: Node<'r>,
    /// How many streams it is made of, one in the other.
    pub(super) depth: u32,
}

impl<'r> Unread<'r> {
    /// A stream made of no other.
    pub(super) fn new(node: Node<'r>) -> Unread<'r> {
        Unread { node, depth: 0 }
    }
}

/// The depth of a stream made of one that is `below` deep.
pub(super) fn deeper(below: u32) -> Result<u32, Fault> {
    if below < MAX_DEPTH {
        return Ok(below + 1);
    }
    Err(Fault::new(
        FaultKind::StackOverflow,
        format!("a stream made of more than {MAX_DEPTH} others, one in the other"),
    ))
}

/// A producer whose turn has started. It is behind a trait so that a [`Node`]
/// can be used for a shorter lifetime than its own, as [`super::held`] does; a
/// `Running` itself cannot.
pub(super) trait Runs {
    /// Asks for the next item.
    fn poll<'x>(&self, cx: &mut Context<'_>) -> Poll<Read<'x>>
    where
        Self: 'x;

    /// What there is without asking: an item, the end, or a failure that is no
    /// signal.
    fn ready<'x>(&self) -> Option<Read<'x>>
    where
        Self: 'x;
}

/// One stream, or what is left of it.
pub(super) enum Node<'r> {
    /// It has ended.
    Over,
    /// Nothing can be read of it. The next read fails with this, and it has
    /// ended then.
    Fails(Fault),
    /// A producer that has not started, and the type of its items.
    Unstarted(Work<'r>, ItemType),
    Running(Box<dyn Runs + 'r>),
    /// A source in Rust, and the type of its items.
    Source(Box<dyn Source + 'r>, ItemType),
    /// The first so many items of another, at least one.
    Take(Box<(Node<'r>, u64)>),
    Merge(Box<Merge<'r>>),
}

/// Two streams as one.
pub(super) struct Merge<'r> {
    sides: [Node<'r>; 2],
    /// Which of them is asked first. After an item from one it is the other.
    next: usize,
    /// Whether both have started.
    begun: bool,
}

impl<'r> Node<'r> {
    pub(super) fn merge(a: Node<'r>, b: Node<'r>) -> Node<'r> {
        Node::Merge(Box::new(Merge {
            sides: [a, b],
            next: 0,
            begun: false,
        }))
    }

    /// The first `n` items of `of`. Of a stream that gives none, nothing is
    /// kept.
    pub(super) fn take(of: Node<'r>, n: u64) -> Node<'r> {
        match n {
            0 => Node::Over,
            n => Node::Take(Box::new((of, n))),
        }
    }

    /// Asks for the next item, for the task `task`. With an end or a failure
    /// it is [`Node::Over`], and what it had is dropped before this returns.
    ///
    /// This and [`Merge::poll`] are on the stack once for each stream that this
    /// one is made of. So all else that takes room there is in functions of its
    /// own, which are not inlined.
    pub(super) fn poll(&mut self, task: &Task<'r>, cx: &mut Context<'_>) -> Poll<Read<'r>> {
        let polled = match self {
            Node::Over => return Poll::Ready(Ok(None)),
            Node::Running(producer) => producer.poll(cx),
            Node::Take(take) => take.0.poll(task, cx),
            Node::Merge(merge) => merge.poll(task, cx),
            _ => self.poll_leaf(task, cx),
        };
        let goes_on = match &polled {
            Poll::Pending => true,
            Poll::Ready(Ok(Some(_))) => self.goes_on(),
            Poll::Ready(_) => false,
        };
        if !goes_on {
            self.end(task);
        }
        polled
    }

    /// Counts an item that it gives, and says whether it can give another.
    fn goes_on(&mut self) -> bool {
        match self {
            Node::Take(take) => {
                take.1 -= 1;
                take.1 > 0
            }
            _ => true,
        }
    }

    /// Closes it: its producers are cancelled, and its sources dropped.
    #[inline(never)]
    fn end(&mut self, task: &Task<'r>) {
        let over = core::mem::replace(self, Node::Over);
        drop_logged(&**task.recorder(), over);
    }

    /// [`Node::poll`] of one that is made of no other.
    #[inline(never)]
    fn poll_leaf(&mut self, task: &Task<'r>, cx: &mut Context<'_>) -> Poll<Read<'r>> {
        self.start(task);
        match self {
            Node::Running(producer) => producer.poll(cx),
            Node::Source(source, item) => {
                let read = match caught(|| source.poll_next(task, cx)) {
                    Ok(Poll::Pending) => return Poll::Pending,
                    Ok(Poll::Ready(read)) => read,
                    Err(fault) => Err(Failure::Fault(fault)),
                };
                Poll::Ready(match read {
                    Ok(Some(v)) if !item.fits(task.descs(), &v) => Err(Failure::Fault(internal(
                        "a source gives an item that is not of its stream's type",
                    ))),
                    read => read,
                })
            }
            Node::Fails(fault) => Poll::Ready(Err(Failure::Fault(fault.clone()))),
            _ => Poll::Ready(Ok(None)),
        }
    }

    /// Starts the producers that it reads and that have not started, the first
    /// of a `merge` first.
    fn start(&mut self, task: &Task<'r>) {
        match self {
            Node::Unstarted(..) => self.start_leaf(task),
            Node::Take(take) => take.0.start(task),
            Node::Merge(merge) => {
                for side in &mut merge.sides {
                    side.start(task);
                }
            }
            _ => {}
        }
    }

    #[inline(never)]
    fn start_leaf(&mut self, task: &Task<'r>) {
        if let Node::Unstarted(work, item) = core::mem::replace(self, Node::Over) {
            // The hook of the producers' turns may panic.
            *self = match caught(|| Running::start(task, work, item)) {
                Ok(running) => Node::Running(Box::new(running)),
                Err(fault) => Node::Fails(fault),
            };
        }
    }

    /// What there is to read without asking for it. None if somebody has to be
    /// asked, or if it is a signal, which has to come out of a wait.
    pub(super) fn ready(&mut self) -> Option<Read<'r>> {
        let read = match self {
            Node::Over => return Some(Ok(None)),
            Node::Fails(fault) => Some(Err(Failure::Fault(fault.clone()))),
            Node::Running(producer) => producer.ready(),
            _ => return None,
        };
        if matches!(read, Some(Ok(None) | Err(_))) {
            // Nothing is left in it, since its producer has ended.
            *self = Node::Over;
        }
        read
    }
}

impl Drop for Merge<'_> {
    /// A source that panics as it goes is on its own: what the other side has
    /// goes too, and may do the same.
    fn drop(&mut self) {
        let mut drops = DropsAll::default();
        for side in &mut self.sides {
            drops.drop(core::mem::replace(side, Node::Over));
        }
        drops.end();
    }
}

impl<'r> Merge<'r> {
    fn poll(&mut self, task: &Task<'r>, cx: &mut Context<'_>) -> Poll<Read<'r>> {
        let mut waits = false;
        for at in [self.next, 1 - self.next] {
            match self.sides[at].poll(task, cx) {
                Poll::Pending => waits = true,
                Poll::Ready(Ok(None)) => {}
                Poll::Ready(Ok(Some(item))) => {
                    self.next = 1 - at;
                    if !self.begun {
                        self.begun = true;
                        // It is not asked before the next read.
                        self.sides[self.next].start(task);
                    }
                    return Poll::Ready(Ok(Some(item)));
                }
                failed => return failed,
            }
        }
        self.begun = true;
        if waits {
            Poll::Pending
        } else {
            Poll::Ready(Ok(None))
        }
    }
}

/// The fault of a second reader (*interim*).
pub(super) fn read_before() -> Fault {
    internal("a stream that was read or passed on before is read again")
}
