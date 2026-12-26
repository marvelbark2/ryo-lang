//! What only this module can see. How streams behave is tested from outside, in
//! `tests/stream_*.rs`.

use core::task::{Context, Poll};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use super::node::Node;
use super::{Producer, Read, Reader, Source, from_source, held, ops};
use crate::abi::{Completion, Failure, FaultKind, Value};
use crate::coll::list_get;
use crate::desc::{DescId, DescTable, Kind, OpaqueClass, TyRef};
use crate::layout::Scalar;
use crate::task::testing::{Program, Sim};
use crate::task::{Task, TurnEnd, TurnKind};

/// The numbers from the first to the second, which counts the times that it is
/// asked.
struct Numbers(i64, i64, Rc<Cell<u32>>);

impl Source for Numbers {
    fn poll_next<'r>(&mut self, _: &Task<'r>, _: &mut Context<'_>) -> Poll<Read<'r>>
    where
        Self: 'r,
    {
        self.2.set(self.2.get() + 1);
        if self.0 > self.1 {
            return Poll::Ready(Ok(None));
        }
        self.0 += 1;
        Poll::Ready(Ok(Some(Value::Scalar(Scalar::Int(self.0 - 1)))))
    }
}

/// `stream<int>`, `[int]` and a sink.
fn table() -> (DescTable, [DescId; 3]) {
    let mut b = DescTable::builder();
    let int = TyRef::of(DescId::INT);
    let class = OpaqueClass::Handle;
    let ids = [
        b.add("stream<int>", Kind::Stream { item: int }),
        b.add("[int]", Kind::List { elem: int }),
        b.add("Sink<int>", Kind::Opaque { class }),
    ];
    (b.build().unwrap(), ids)
}

fn run(body: impl for<'r> AsyncFnOnce(&Task<'r>, [DescId; 3])) {
    let (descs, ids) = table();
    let sim = Sim::new(Rc::new(Program::new(Arc::new(descs))));
    let turn = sim.runtime().turn(TurnKind::Test);
    let end = turn.run([], async |task: Task<'_>, []| {
        let before = task.region().stats();
        body(&task, ids).await;
        let after = task.region().stats();
        assert_eq!(
            (after.live(), after.handles),
            (before.live(), before.handles)
        );
        Ok(())
    });
    assert_eq!(sim.block_on(end), TurnEnd::Value(()));
}

/// The list of `collect` has a limit, whose real value is too large for a test:
/// as many items fit, and one more is a fault that closes the stream.
#[test]
fn collect_has_a_limit() {
    run(async |task, [stream, list, _]| {
        for (items, limit) in [(0, 0), (3, 3), (3, 4), (3, 2), (1, 0), (1_000, 7)] {
            let asked = Rc::new(Cell::new(0));
            let s = task.with_cx(|cx| {
                let numbers = Numbers(1, items, asked.clone());
                from_source(cx, &cx.descs()[stream], numbers).unwrap()
            });
            let all = task.with_cx(|cx| ops::collect(cx, &cx.descs()[list], &s, limit));
            let all = task.wait(Box::pin(all.unwrap())).await;
            if items as usize <= limit {
                let Completion::Ready(Value::Obj(all)) = all else {
                    panic!("{all:?}");
                };
                assert_eq!(all.val().list_len(), Some(items as usize));
                assert!(list_get(all.val(), items).is_err());
                assert_eq!(asked.get() as i64, items + 1);
            } else {
                let Completion::Failed(Failure::Fault(fault)) = all else {
                    panic!("{all:?}");
                };
                assert_eq!(fault.kind, FaultKind::Overflow);
                assert_eq!(asked.get() as usize, limit + 1);
            }
            // The source is gone, whichever it was.
            assert_eq!(Rc::strong_count(&asked), 1);
        }
    });
}

/// An object of another module's, though a handle, has no state of a stream's
/// and no sender.
#[test]
fn another_handle_is_no_stream() {
    struct Socket;
    impl crate::handle::Resource for Socket {
        fn close(self: Box<Self>) {}
    }
    run(async |task, [stream, _, sink]| {
        let host = crate::region::RegionHost::new(task.region(), task.descs());
        for ty in [stream, sink] {
            let ty = &task.descs()[ty];
            let socket = crate::handle::new_object(&host, ty, Box::new(Socket)).unwrap();
            assert!(held::look(socket.val(), |_| ()).is_none());
            assert!(held::take(&socket).is_none());
            assert!(held::sender(&socket).is_none());
            // Nor was it closed by that.
            assert!(crate::handle::is_open(socket.val()));
            let read = Reader::open(socket.clone()).read(task).await;
            assert!(matches!(read, Err(Failure::Fault(f)) if f.kind == FaultKind::Internal));
        }
    });
}

/// What is still to be read can be used for a shorter time than its own. The
/// compiler checks it: `held::take` relies on it.
#[test]
fn a_state_can_be_used_for_a_shorter_time() {
    fn node<'s: 'r, 'r>(n: Node<'s>) -> Node<'r> {
        n
    }
    fn source<'s: 'r, 'r>(s: Box<dyn Source + 's>) -> Box<dyn Source + 'r> {
        s
    }
    fn producer<'s: 'r, 'r>(p: Box<dyn Producer + 's>) -> Box<dyn Producer + 'r> {
        p
    }
    let _ = (node, source, producer);
}
