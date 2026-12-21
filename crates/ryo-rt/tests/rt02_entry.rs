//! Moved arguments a native never takes (D-36): their counts are the
//! callee's, and they are given back when the call ends, whether the body
//! returns, fails or panics, and when the call's word counts are wrong but
//! its argument words can still be read. A count left on its object until
//! the region ends would keep an updating method from changing it in place.

#![deny(unsafe_code)]

mod rt02_support;

use std::cell::RefCell;
use std::rc::Rc;

use rt02_support::*;
use ryo_rt::abi::{
    Args, CallArg, Called, Failure, FaultKind, Moved, Native, NativeCx, NativeSig, Param,
    ResultShape, Results, Status, entry,
};
use ryo_rt::handle::{self, Resource};
use ryo_rt::layout::{Slot, Word};
use ryo_rt::region::{Region, RegionHost};

/// `ignore(xs: [int])`, the receiver moved and never taken.
struct Ignore;

impl Native for Ignore {
    const SIG: NativeSig<'static> = NativeSig::new(&[Param::moved(Slot::REF)], ResultShape::Void);

    fn run<'r>(_: &mut NativeCx<'_, 'r>, _: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
        Status::Done
    }
}

/// `boom(xs: [int])`, moved, which panics before taking it.
struct Boom;

impl Native for Boom {
    const SIG: NativeSig<'static> = NativeSig::new(&[Param::moved(Slot::REF)], ResultShape::Void);

    fn run<'r>(_: &mut NativeCx<'_, 'r>, _: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
        panic!("boom")
    }
}

/// `second(a: [int], b: [int])`, both moved, which takes `b` only and
/// gives it back itself.
struct Second;

impl Native for Second {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::moved(Slot::REF), Param::moved(Slot::REF)],
        ResultShape::Void,
    );

    fn run<'r>(_: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
        drop(args.take(1));
        Status::Done
    }
}

fn is_done(c: &Result<Called<'_>, ryo_rt::abi::WriteError>) -> bool {
    matches!(c, Ok(Called::Done(_)))
}

fn internal_fault(c: Result<Called<'_>, ryo_rt::abi::WriteError>) -> String {
    match c {
        Ok(Called::Failed(Failure::Fault(f))) if f.kind == FaultKind::Internal => {
            f.message.into_owned()
        }
        Ok(Called::Done(_)) => panic!("expected the fault `internal`, got done"),
        Ok(Called::Failed(f)) => panic!("expected the fault `internal`, got {f:?}"),
        Ok(Called::Waiting(_)) => panic!("expected the fault `internal`, got waiting"),
        Err(e) => panic!("expected the fault `internal`, got {e:?}"),
    }
}

#[test]
fn a_moved_argument_the_native_never_takes_is_given_back() {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();

    // The only count, moved in a `Moved`.
    let xs = ints(&mut cx, ids.ints, &[1, 2, 3]);
    let m = Moved::new(xs);
    assert!(is_done(
        &cx.call_native::<Ignore>(&[CallArg::moved(&m)], None)
    ));
    assert!(m.is_taken());
    assert_eq!(
        region.stats().live(),
        0,
        "the object was freed with its count"
    );

    // A count retained for the call from a borrowed `Owned`.
    let ys = ints(&mut cx, ids.ints, &[4]);
    assert!(is_done(
        &cx.call_native::<Ignore>(&[CallArg::owned(&ys)], None)
    ));
    assert_eq!(ys.val().count(), 1, "the retained count was given back");
    drop(ys);

    // Two moved arguments, one taken by the native: neither stays.
    let a = Moved::new(ints(&mut cx, ids.ints, &[1]));
    let b = Moved::new(ints(&mut cx, ids.ints, &[2]));
    assert!(is_done(&cx.call_native::<Second>(
        &[CallArg::moved(&a), CallArg::moved(&b)],
        None
    )));
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn a_moved_argument_is_given_back_when_the_native_panics() {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let m = Moved::new(ints(&mut cx, ids.ints, &[1, 2]));
    let message = internal_fault(cx.call_native::<Boom>(&[CallArg::moved(&m)], None));
    assert!(message.contains("boom"), "{message}");
    assert_eq!(region.stats().live(), 0);
}

/// A resource whose `close` panics.
struct Broken(Rc<RefCell<u32>>);

impl Resource for Broken {
    fn close(self: Box<Self>) {
        *self.0.borrow_mut() += 1;
        panic!("closing failed");
    }
}

/// Giving back an untaken moved handle object closes its resource; a panic
/// of that `close` becomes the fault `internal`, never an unwinding out of
/// the native entry.
#[test]
fn a_close_that_panics_while_an_argument_is_given_back_is_the_fault_internal() {
    let (descs, ids) = table();
    let closed = Rc::new(RefCell::new(0));
    let region = Region::new();
    let h_host = RegionHost::new(&region, &descs);
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let h = handle::new_object(
        &h_host,
        &descs[ids.stream],
        Box::new(Broken(closed.clone())),
    )
    .unwrap();
    let m = Moved::new(h);
    let message = internal_fault(cx.call_native::<Ignore>(&[CallArg::moved(&m)], None));
    assert!(message.contains("closing failed"), "{message}");
    assert_eq!(*closed.borrow(), 1, "closed once");
    assert_eq!(region.open_handles(), 0);
    assert_eq!(region.stats().live(), 0);
}

/// A call whose result words are the wrong number never runs its body;
/// its argument words still match the signature, so the moved count is
/// given back. With the wrong number of argument words nothing is read,
/// and the count stays until its region ends.
#[test]
#[allow(unsafe_code)]
fn a_call_with_the_wrong_number_of_words_gives_back_what_it_can_read() {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let e = entry::<Ignore>();

    let xs = ints(&mut cx, ids.ints, &[1, 2, 3]);
    let words = [xs.into_word()];
    let mut out = [Word::ZERO; 1];
    // SAFETY: `cx` is a valid context; `words` holds the one argument word
    // of `Ignore::SIG`, a count of a live list given to the callee; `out`
    // holds one writable word (one more than the signature's none, which
    // `run_native` checks).
    let status = unsafe { e(&mut cx, words.as_ptr(), 1, out.as_mut_ptr(), 1) };
    assert_eq!(status.status(), Some(Status::Failed));
    assert!(matches!(
        cx.channel().take_failure(),
        Some(Failure::Fault(f)) if f.kind == FaultKind::Internal
    ));
    assert_eq!(region.stats().live(), 0, "the moved count was given back");

    let ys = ints(&mut cx, ids.ints, &[4]);
    let words = [ys.into_word(), Word::ZERO];
    // SAFETY: as above, with two argument words where the signature has
    // one: `run_native` checks the number and reads none of them.
    let status = unsafe { e(&mut cx, words.as_ptr(), 2, out.as_mut_ptr(), 0) };
    assert_eq!(status.status(), Some(Status::Failed));
    assert!(cx.channel().take_failure().is_some());
    assert_eq!(region.stats().live(), 1, "unread, the count stays");
    // SAFETY: the word is the count given above, never read by the call.
    drop(unsafe { ryo_rt::abi::Owned::from_word(words[0]) });
    assert_eq!(region.stats().live(), 0);
}
