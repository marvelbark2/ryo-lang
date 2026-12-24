//! The natives that the examples call, for runs without a task: what an image
//! is linked with here.

use std::future::poll_fn;
use std::task::Poll;

use ryo_ir::image::Image;
use ryo_rt::abi::{
    Args, Completion, Failure, Native, NativeCx, NativeFn, NativeSig, Param, ResultShape, Results,
    Status, TypeArg, Value, ValueOf,
};
use ryo_rt::coll::ListMut;
use ryo_rt::layout::{ScalarKind, Slot};
use ryo_vm::native::{Natives, Record};

/// Takes one element out of a list, and gives both back.
struct RemoveAt;

impl Native for RemoveAt {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::receiver(), Param::new(Slot::scalar(ScalarKind::Int))],
        ResultShape::ReceiverAnd(ValueOf::Arg(TypeArg::new(0))),
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let mut list = args.take(0).expect("a list");
        let taken = ListMut::of(cx, &mut list).and_then(|mut l| l.remove_at(cx, args.int(1)));
        match taken {
            Ok(item) => {
                out.put_updated(list, item).expect("a list and an element");
                Status::Done
            }
            Err(e) => cx.fail(Failure::Fault(e.fault())),
        }
    }
}

/// Lets the runtime of the test run once, however long it is to sleep: there
/// is no clock.
struct Sleep;

impl Native for Sleep {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::new(Slot::scalar(ScalarKind::Duration))],
        ResultShape::Void,
    );

    fn run<'r>(cx: &mut NativeCx<'_, 'r>, _: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
        let mut slept = false;
        cx.wait(Box::pin(poll_fn(move |cx| {
            if std::mem::replace(&mut slept, true) {
                return Poll::Ready(Completion::Ready(Value::Void));
            }
            cx.waker().wake_by_ref();
            Poll::Pending
        })))
    }
}

pub static RECORDS: [Record; 2] = [
    Record::new(NativeFn::new::<RemoveAt>("std_coll_remove_at"), false),
    Record::new(NativeFn::new::<Sleep>("std_turns_sleep"), true),
];

/// The natives of an image.
pub fn linked(image: &Image) -> Natives {
    Natives::link(image, &[&RECORDS]).unwrap_or_else(|e| panic!("{e:?}"))
}
