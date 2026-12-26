//! The functions of streams: those that make one out of others, and the one
//! that reads to the end.

use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};

use super::node::{Node, Unread, deeper, read_before};
use super::turn::Work;
use super::{Producer, Reader, Sender, Task, held, internal, made_for};
use crate::abi::{Completion, Failure, Fault, FaultKind, HeldFuture, NativeCx, Owned, Val, Value};
use crate::coll::{CollError, ListMut, list_with_capacity};
use crate::desc::TypeDesc;
use crate::layout::Scalar;
use crate::task::another;

/// The depth of the stream `v`, which nobody has read or passed on.
fn depth_of(v: Val<'_>) -> Result<u32, Fault> {
    held::look(v, |unread| unread.depth).ok_or_else(read_before)
}

/// What the stream still has to be read, which it has no more.
fn passed_on<'r>(stream: &Owned<'r>) -> Result<Node<'r>, Fault> {
    held::take(stream)
        .map(|unread| unread.node)
        .ok_or_else(read_before)
}

/// `s.map(f)`, or `s.filter(f)` if it `keeps` the items for which `f` is true.
pub(super) fn each<'r>(
    cx: &mut NativeCx<'_, 'r>,
    ty: &'r TypeDesc,
    s: &Owned<'r>,
    f: Owned<'r>,
    keeps: bool,
) -> Result<Owned<'r>, Fault> {
    let (task, item) = made_for(cx, ty)?;
    let depth = deeper(depth_of(s.val())?)?;
    let of = passed_on(s)?;
    let work = Work::Producer(Box::new(Each { of, f, keeps }));
    let node = Node::Unstarted(work, item);
    held::stream(&task, ty, Unread { node, depth })
}

/// `s.take(n)`.
pub(super) fn take<'r>(
    cx: &mut NativeCx<'_, 'r>,
    ty: &'r TypeDesc,
    s: &Owned<'r>,
    n: i64,
) -> Result<Owned<'r>, Fault> {
    let (task, _) = made_for(cx, ty)?;
    let n = u64::try_from(n).map_err(|_| {
        Fault::new(
            FaultKind::Index,
            format!("{n} items cannot be taken from a stream"),
        )
    })?;
    let depth = deeper(depth_of(s.val())?)?;
    let node = Node::take(passed_on(s)?, n);
    held::stream(&task, ty, Unread { node, depth })
}

/// `merge(a, b)`.
pub(super) fn merge<'r>(
    cx: &mut NativeCx<'_, 'r>,
    ty: &'r TypeDesc,
    a: &Owned<'r>,
    b: &Owned<'r>,
) -> Result<Owned<'r>, Fault> {
    let (task, _) = made_for(cx, ty)?;
    let depth = deeper(depth_of(a.val())?.max(depth_of(b.val())?))?;
    if a.val().ptr_eq(b.val()) {
        return Err(internal("a stream is merged with itself"));
    }
    let node = Node::merge(passed_on(a)?, passed_on(b)?);
    held::stream(&task, ty, Unread { node, depth })
}

/// The producer of `map` and `filter`: a turn that reads the original.
struct Each<'r> {
    of: Node<'r>,
    f: Owned<'r>,
    keeps: bool,
}

impl<'m> Producer for Each<'m> {
    fn run<'r>(self: Box<Self>, task: Task<'r>, out: Sender<'r>) -> HeldFuture<'r, ()>
    where
        Self: 'r,
    {
        let Each { of, f, keeps } = *self;
        Box::pin(async move {
            // Whatever ends this drops the reader, which closes the original.
            let mut reader = Reader::of(of);
            while let Some(item) = reader.read(&task).await? {
                let kept = keeps.then(|| another(&item));
                let made = task.call(&f, vec![item]).await?;
                match (kept, made) {
                    (None, made) => out.send(&task, made).await?,
                    (Some(item), Value::Scalar(Scalar::Bool(true))) => {
                        out.send(&task, item).await?;
                    }
                    (Some(_), Value::Scalar(Scalar::Bool(false))) => {}
                    (Some(_), _) => {
                        return Err(Failure::Fault(internal(
                            "the function of a `filter` yields no `bool`",
                        )));
                    }
                }
            }
            Ok(())
        })
    }
}

/// `s.collect()`: a future that reads all of `s` into a list of the type `ty`,
/// which may have `limit` elements. It is not a wait of the task yet.
pub(super) fn collect<'r>(
    cx: &mut NativeCx<'_, 'r>,
    ty: &'r TypeDesc,
    s: &Owned<'r>,
    limit: usize,
) -> Result<Collect<'r>, Fault> {
    let task = cx.task().cloned();
    let task = task.ok_or_else(|| internal("a stream is read by no task"))?;
    let list = list_with_capacity(cx, ty, 0).map_err(|e| e.fault())?;
    Ok(Collect {
        reader: Reader::of(passed_on(s)?),
        task,
        list: Some(list),
        limit,
    })
}

pub(super) struct Collect<'r> {
    reader: Reader<'r>,
    task: Task<'r>,
    /// Until it is yielded.
    list: Option<Owned<'r>>,
    limit: usize,
}

impl<'r> Collect<'r> {
    fn push(&mut self, item: Value<'r>) -> Result<(), CollError> {
        let limit = self.limit;
        let list = self.list.as_mut().expect("the list is not yielded yet");
        self.task.with_cx(|cx| {
            let mut list = ListMut::of(cx, list)?;
            if list.len() >= limit {
                return Err(CollError::TooLong);
            }
            list.push(cx, item)
        })
    }
}

impl<'r> Future for Collect<'r> {
    type Output = Completion<'r>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Completion<'r>> {
        let this = &mut *self;
        loop {
            let read = match this.reader.poll_next(&this.task, cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(read) => read,
            };
            let failure = match read {
                Ok(Some(item)) => match this.push(item) {
                    Ok(()) => continue,
                    Err(e) => Failure::Fault(e.fault()),
                },
                Ok(None) => {
                    let list = this.list.take().expect("the list is yielded once");
                    return Poll::Ready(Completion::Ready(Value::Obj(list)));
                }
                Err(failure) => failure,
            };
            return Poll::Ready(Completion::Failed(failure));
        }
    }
}
