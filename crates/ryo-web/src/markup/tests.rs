//! What cannot be reached from outside of the module: a write whose parts
//! answer by a script, the greatest length, and bodies that nobody here made.

use std::cell::RefCell;
use std::future::Future;
use std::hash::{DefaultHasher, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::sync::LazyLock;
use std::task::{Context, Poll, Waker};

use ryo_codec::text::location::{CLASS, Location, PATH_HOOKS};
use ryo_plan::common::{Place, Signature, Ty};
use ryo_plan::id::{FuncId, TypeId};
use ryo_plan::markup::{AttributeKind, Escape, HoleValue, MarkupPiece, MarkupPlan};
use ryo_rt::abi::{
    Failure, Fault, FaultKind, Item, NativeCx, NewBody, NewObj, Output, Owned, SignalKind, Value,
    WriteStep,
};
use ryo_rt::cmp::{self, CmpError};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, Kind, OpaqueClass, OwnerBodies, TyRef};
use ryo_rt::layout::{Scalar, ScalarKind};
use ryo_rt::region::{Region, RegionHost};
use ryo_rt::text::value::new_str;

use super::body::{self, HEAD, Html, Record};
use super::draft::{Argument, Draft};
use super::escape::Position;
use super::write::{Form, walk};
use super::{HTML_HOOKS, Markup, Operands, RAW_HOOKS, argument, fallback, raw};
use crate::deferred::{InPlace, Then};

static DESCS: LazyLock<DescTable> = LazyLock::new(|| {
    let mut b = DescBuilder::new();
    b.set_hooks(DescId::HTML, &HTML_HOOKS).unwrap();
    b.build().unwrap()
});

/// Runs `f` in a region of its own, which has to be empty afterwards.
fn inside(f: impl for<'r> FnOnce(&'r Region)) {
    let region = Region::new();
    f(&region);
    assert_eq!(region.stats().live(), 0, "an object was not given back");
    assert_eq!(region.open_handles(), 0);
}

fn host(region: &Region) -> RegionHost<'_> {
    RegionHost::new(region, &DESCS)
}

/// A future that is ready when it is polled for the `n`th time after the first.
struct Wait(u32);

impl Future for Wait {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 == 0 {
            return Poll::Ready(());
        }
        self.0 -= 1;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

fn finish<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = future.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

// ── a write with a script ────────────────────────────────────────────────────

/// What a part does, by its component.
#[derive(Clone, Debug)]
enum Does {
    /// It gives this text, and then these parts, each followed by a `;`.
    Gives(&'static str, Vec<u32>),
    Nothing,
    Fault,
    Signal,
    Panics,
    /// It waits so many times, and then does this. Each wait is polled twice.
    After(u32, Box<Does>),
    /// What it waits for fails.
    WaitFails,
}

/// A page `text`, then these parts, each followed by a `;`. Each part has a
/// `str` as its argument, so that a count that is kept shows.
fn page<'r>(cx: &mut NativeCx<'_, 'r>, text: &str, parts: &[u32]) -> Owned<'r> {
    let mut draft = Draft::with_capacity(0);
    draft.text(text, Position::Content).unwrap();
    for &component in parts {
        let given = vec![Argument::Object(new_str(cx, "given").unwrap())];
        let name = format!("t.C{component}");
        draft.part(FuncId(component), &name, given, None).unwrap();
        draft.markup(b";", false).unwrap();
    }
    draft.finish(cx).unwrap()
}

fn fault<'r>(message: &'static str) -> Failure<'r> {
    Failure::Fault(Fault::new(FaultKind::Internal, message))
}

fn does<'r>(cx: &mut NativeCx<'_, 'r>, script: &Does) -> InPlace<'r> {
    match script {
        Does::Gives(text, parts) => InPlace::Html(page(cx, text, parts)),
        Does::Nothing => InPlace::Nothing,
        Does::Fault => InPlace::Failed(fault("it failed")),
        Does::Signal => InPlace::Failed(Failure::Signal(SignalKind::Cancel)),
        Does::Panics => panic!("a part panics"),
        Does::After(0, then) => does(cx, then),
        Does::After(n, then) => {
            let next = Does::After(n - 1, then.clone());
            // Counts of the region across the wait, as a component has them.
            let held = new_str(cx, "held").unwrap();
            InPlace::Waiting(Box::pin(async move {
                Wait(1).await;
                let then: Then<'r> = Box::new(move |cx| {
                    assert_eq!(held.val().str(), Some("held"));
                    does(cx, &next)
                });
                Ok(then)
            }))
        }
        Does::WaitFails => InPlace::Waiting(Box::pin(async {
            Wait(1).await;
            Err(fault("the wait failed"))
        })),
    }
}

/// How a write ended, and which components were asked, in order.
type Ended = (Result<String, String>, Vec<u32>);

/// Where a write is dropped: at this wait, counted from 0, before or after the
/// future was polled.
type Stop = (u32, bool);

/// Writes `>` and the parts, whose components do as `script` says, and goes on
/// after each wait until `stop`, at which all is dropped.
fn run(script: &[Does], form: Form, parts: &[u32], stop: Option<Stop>) -> Ended {
    let asked = Rc::new(RefCell::new(Vec::new()));
    let mut ended = Ok(String::new());
    inside(|region| ended = run_in(region, script, form, parts, stop, &asked));
    let asked = asked.take();
    (ended, asked)
}

fn run_in<'r>(
    region: &'r Region,
    script: &[Does],
    form: Form,
    parts: &[u32],
    stop: Option<Stop>,
    asked: &Rc<RefCell<Vec<u32>>>,
) -> Result<String, String> {
    let mut host = host(region);
    let first = page(&mut host.cx(), ">", parts);
    let (log, script) = (asked.clone(), script.to_vec());
    let evaluate = move |cx: &mut NativeCx<'_, 'r>, html: &Owned<'r>, part: u32| {
        let read = Html::of(html.val()).unwrap();
        let FuncId(component) = read.part(part).unwrap().component;
        let Some(Value::Obj(given)) = argument(html, part, 0) else {
            panic!("the argument")
        };
        assert_eq!(given.val().str(), Some("given"));
        log.borrow_mut().push(component);
        does(cx, &script[component as usize])
    };
    let mut out = Output::new();
    out.push_str("out");
    let mut step = walk(&mut host.cx(), first, out, form, evaluate);
    for wait in 0.. {
        let pending = match step {
            WriteStep::Done(out) => {
                let all = String::from_utf8(out.into_bytes()).unwrap();
                return Ok(all.strip_prefix("out").unwrap().to_owned());
            }
            WriteStep::Failed(Failure::Fault(fault)) => return Err(fault.message.into_owned()),
            WriteStep::Failed(failure) => return Err(format!("{failure:?}")),
            WriteStep::NoForm(_) => panic!("a write has a form"),
            WriteStep::Waiting(pending) => pending,
        };
        if let Some((_, polled)) = stop.filter(|stop| stop.0 == wait) {
            let mut future = Box::pin(pending.wait());
            if polled {
                let mut cx = Context::from_waker(Waker::noop());
                assert!(future.as_mut().poll(&mut cx).is_pending());
            }
            return Err("dropped".into());
        }
        let next = finish(pending.wait());
        step = host.cx().go_on(next);
    }
    unreachable!("it goes on until it ends")
}

fn after(n: u32, then: Does) -> Does {
    Does::After(n, Box::new(then))
}

/// The script runs to this end in both forms, and all of it is given back
/// wherever it is dropped; `waits` says how often it waits.
#[track_caller]
fn ends(script: &[Does], waits: u32, expected: Result<&str, &str>, order: &[u32]) {
    let expected = expected.map(str::to_owned).map_err(str::to_owned);
    let (ended, asked) = run(script, Form::Markup, &[0, 1], None);
    assert_eq!((&ended, &asked[..]), (&expected, order));
    // Nothing here is escaped in a string.
    let (ended, asked) = run(script, Form::Json, &[0, 1], None);
    assert_eq!(ended, expected.map(|s| format!("\"{s}\"")));
    assert_eq!(asked, order);
    for form in [Form::Markup, Form::Json] {
        for wait in 0..waits {
            for polled in [false, true] {
                let (ended, _) = run(script, form, &[0, 1], Some((wait, polled)));
                assert_eq!(ended, Err("dropped".into()));
            }
        }
        let past = Some((waits, false));
        assert_ne!(run(script, form, &[0, 1], past).0, Err("dropped".into()));
    }
}

#[test]
fn parts_are_written_where_they_stand_and_in_order() {
    use Does::*;
    // `&gt;` is the text of the first value.
    ends(
        &[Gives("a", vec![]), Gives("b", vec![])],
        0,
        Ok("&gt;a;b;"),
        &[0, 1],
    );
    ends(&[Nothing, Gives("b", vec![])], 0, Ok("&gt;;b;"), &[0, 1]);
    // What a part gives has parts of its own (§14.7(6)): they come before what
    // follows it.
    let script = [
        Gives("a", vec![2, 3]),
        Gives("b", vec![3]),
        Gives("c", vec![4]),
        Nothing,
        Gives("e", vec![]),
    ];
    ends(&script, 0, Ok("&gt;ace;;;;b;;"), &[0, 2, 4, 3, 1, 3]);
}

#[test]
fn a_write_goes_on_after_a_wait() {
    use Does::*;
    let done = || Gives("a", vec![]);
    ends(&[after(1, done()), done()], 1, Ok("&gt;a;a;"), &[0, 1]);
    ends(&[after(2, done()), done()], 2, Ok("&gt;a;a;"), &[0, 1]);
    ends(
        &[after(1, Nothing), after(2, done())],
        3,
        Ok("&gt;;a;"),
        &[0, 1],
    );
    // A part inside of what came after a wait waits as well.
    let script = [
        after(2, Gives("a", vec![2, 2])),
        after(1, Nothing),
        after(1, Gives("c", vec![])),
    ];
    ends(&script, 5, Ok("&gt;ac;c;;;"), &[0, 2, 2, 1]);
}

#[test]
fn a_failure_ends_the_whole() {
    use Does::*;
    let after_it = Gives("b", vec![]);
    ends(&[Fault, after_it.clone()], 0, Err("it failed"), &[0]);
    ends(
        &[after(1, Fault), after_it.clone()],
        1,
        Err("it failed"),
        &[0],
    );
    ends(
        &[WaitFails, after_it.clone()],
        1,
        Err("the wait failed"),
        &[0],
    );
    ends(
        &[Nothing, after(2, Signal)],
        2,
        Err("Signal(Cancel)"),
        &[0, 1],
    );
    let script = [Gives("a", vec![2]), after_it, WaitFails];
    ends(&script, 1, Err("the wait failed"), &[0, 2]);
}

#[test]
fn a_panic_gives_all_back() {
    use Does::*;
    let end = |script: &[Does]| {
        let region = Region::new();
        let asked = Rc::default();
        let end = catch_unwind(AssertUnwindSafe(|| {
            run_in(&region, script, Form::Markup, &[0], None, &asked)
        }));
        assert_eq!(region.stats().live(), 0);
        end.map_err(|said| *said.downcast_ref::<&str>().unwrap())
    };
    // It goes on to whoever called, or to whoever goes on after the wait: that
    // makes a fault of it.
    assert_eq!(end(&[Panics]), Err("a part panics"));
    assert_eq!(end(&[Gives("a", vec![1]), Panics]), Err("a part panics"));
    let fault = Ok(Err("a part panics".to_owned()));
    assert_eq!(end(&[after(1, Panics)]), fault);
    assert_eq!(end(&[Gives("a", vec![1]), after(2, Panics)]), fault);
}

#[test]
fn what_a_part_gives_is_escaped_for_json() {
    let mut said = None;
    inside(|region| {
        let mut host = host(region);
        let first = page(&mut host.cx(), "\"", &[0]);
        let mut cx = host.cx();
        let step = walk(&mut cx, first, Output::new(), Form::Json, |cx, _, _| {
            InPlace::Html(page(cx, "\\\n\"", &[]))
        });
        let WriteStep::Done(out) = step else {
            panic!("{step:?}")
        };
        said = Some(String::from_utf8(out.into_bytes()).unwrap());
    });
    assert_eq!(said.unwrap(), r#""\"\\\n\";""#);
}

/// Writes one value twice, going on with the two by turns, and with the second
/// twice as fast.
fn twice<'r>(region: &'r Region, script: &[Does]) -> [String; 2] {
    let mut host = host(region);
    let v = page(&mut host.cx(), "", &[0, 1]);
    let mut both = [Form::Markup, Form::Json].map(|form| {
        let script = script.to_vec();
        let evaluate = move |cx: &mut NativeCx<'_, 'r>, html: &Owned<'r>, part: u32| {
            let part = Html::of(html.val()).unwrap().part(part).unwrap();
            does(cx, &script[part.component.0 as usize])
        };
        let (cx, v) = (&mut host.cx(), v.clone());
        Some(walk(cx, v, Output::new(), form, evaluate))
    });
    let mut ends = [String::new(), String::new()];
    for i in [0, 1, 1].into_iter().cycle().take(20) {
        both[i] = match both[i].take() {
            Some(WriteStep::Waiting(pending)) => {
                let next = finish(pending.wait());
                Some(host.cx().go_on(next))
            }
            Some(WriteStep::Done(out)) => {
                ends[i] = String::from_utf8(out.into_bytes()).unwrap();
                None
            }
            None => None,
            Some(step) => panic!("{step:?}"),
        };
    }
    ends
}

#[test]
fn one_value_is_written_twice_at_once() {
    // Each write has its own place in the value, and nothing of the other's.
    use Does::*;
    let script = [
        after(1, Gives("a", vec![2])),
        after(2, Gives("b", vec![])),
        after(1, Nothing),
    ];
    inside(|region| assert_eq!(twice(region, &script), ["a;;b;", "\"a;;b;\""]));
}

/// Writes a value whose part gives the next, `deep` times. Every tenth waits
/// first.
fn chain<'r>(region: &'r Region, form: Form, deep: u32) -> usize {
    let next = move |cx: &mut NativeCx<'_, 'r>, n: u32| match n {
        n if n == deep => InPlace::Nothing,
        n => InPlace::Html(page(cx, "x", &[n])),
    };
    let evaluate = move |cx: &mut NativeCx<'_, 'r>, html: &Owned<'r>, part: u32| {
        let read = Html::of(html.val()).unwrap();
        let n = read.part(part).unwrap().component.0 + 1;
        if !n.is_multiple_of(10) {
            return next(cx, n);
        }
        InPlace::Waiting(Box::pin(async move {
            let then: Then<'r> = Box::new(move |cx| next(cx, n));
            Ok(then)
        }))
    };
    let mut host = host(region);
    let first = page(&mut host.cx(), "", &[0]);
    let mut step = walk(&mut host.cx(), first, Output::new(), form, evaluate);
    loop {
        match step {
            WriteStep::Done(out) => return out.as_bytes().len(),
            WriteStep::Waiting(pending) => {
                let next = finish(pending.wait());
                step = host.cx().go_on(next);
            }
            step => panic!("{step:?}"),
        }
    }
}

#[test]
fn parts_that_each_give_the_next_take_no_stack() {
    const DEEP: u32 = 100_000;
    let thread = std::thread::Builder::new().stack_size(256 * 1024);
    let thread = thread.spawn(|| {
        // An `x` for each but the last, and a `;` for each.
        let written = 2 * DEEP as usize - 1;
        inside(|region| assert_eq!(chain(region, Form::Markup, DEEP), written));
        inside(|region| assert_eq!(chain(region, Form::Json, DEEP), written + 2));
    });
    thread.unwrap().join().unwrap();
}

// ── the greatest length ──────────────────────────────────────────────────────

/// What a draft of at most 8 bytes says to this, after `1234` is in it.
fn within(f: impl for<'r> Fn(&mut Draft<'r>, &Owned<'r>) -> Result<(), Fault>) -> Option<String> {
    let mut written = None;
    inside(|region| {
        let mut host = host(region);
        let other = page(&mut host.cx(), "56789", &[]);
        let mut draft = Draft::within(8);
        draft.text("1234", Position::Content).unwrap();
        match f(&mut draft, &other) {
            Ok(()) => {
                let made = draft.finish(&mut host.cx()).unwrap();
                written = Html::of(made.val()).unwrap().whole().map(str::to_owned);
            }
            Err(fault) => assert_eq!(fault.kind, FaultKind::Overflow),
        }
    });
    written
}

#[test]
fn a_text_that_is_too_long_is_an_overflow() {
    let text = |s: &'static str, position| within(move |draft, _| draft.text(s, position));
    let markup = |s: &'static str| within(move |draft, _| draft.markup(s.as_bytes(), false));
    let script = |s: &'static str| within(move |draft, _| draft.script(s.as_bytes()));
    assert_eq!(markup("5678").as_deref(), Some("12345678"));
    assert_eq!(markup("56789"), None);
    for position in [
        Position::Content,
        Position::Attribute,
        Position::TrustedAttribute,
    ] {
        assert_eq!(text("5678", position).as_deref(), Some("12345678"));
        assert_eq!(text("56789", position), None);
        // It is the escaped text that counts.
        assert_eq!(text("567&", position), None);
    }
    assert_eq!(text("<", Position::Content).as_deref(), Some("1234&lt;"));
    assert_eq!(text("&", Position::Content), None);
    assert_eq!(script("5678").as_deref(), Some("12345678"));
    assert_eq!(script("\"<\""), None);
    let html = within(|draft, other| draft.html(Html::of(other.val()).unwrap(), other));
    assert_eq!(html, None);
    assert!(within(|draft, _| draft.room(4)).is_some());
    assert_eq!(within(|draft, _| draft.room(5)), None);
    assert_eq!(within(|draft, _| draft.room(usize::MAX)), None);
}

/// The operands of a plan with one.
struct One<'r>(Owned<'r>);

impl<'r> Operands<'r> for One<'r> {
    fn item(&self, _: u32) -> Option<Item<'_>> {
        Some(Item::Obj(self.0.val()))
    }

    fn own(&self, _: u32) -> Option<Owned<'r>> {
        Some(self.0.clone())
    }
}

/// A list of the type `ty` with `n` texts of ten bytes, each a value of the type
/// `leaf`. In a list of lists they are five to a list.
fn tens<'r>(host: &mut RegionHost<'r>, ty: DescId, leaf: DescId, n: usize) -> Owned<'r> {
    let descs = host.descs();
    let mut cx = host.cx();
    let Kind::List { elem } = descs[ty].kind() else {
        let made = match Location::of(&descs[leaf]) {
            Some(path) => path
                .check("/123456789")
                .unwrap()
                .make(&mut cx, &descs[leaf]),
            None if raw::is_raw(&descs[leaf]) => raw::make(&mut cx, &descs[leaf], "0123456789"),
            None if leaf == DescId::HTML => Ok(page(&mut cx, "0123456789", &[])),
            None => return new_str(&mut cx, "0123456789").unwrap(),
        };
        return made.unwrap();
    };
    let (each, n) = match descs[elem.desc].kind() {
        Kind::List { .. } => (5, n.div_ceil(5)),
        _ => (1, n),
    };
    let one = tens(host, elem.desc, leaf, each);
    let mut out = NewObj::list(&mut host.cx(), &descs[ty], n).unwrap();
    (0..n).for_each(|_| out.push(one.clone()).unwrap());
    out.finish().unwrap()
}

/// Runs a plan of this one piece, whose operand is `v` of the type `ty`, for a
/// page of `limit` bytes: how it ends, and what is written by then.
fn run_within<'r>(
    limit: usize,
    descs: &'r DescTable,
    piece: MarkupPiece,
    ty: DescId,
    v: Owned<'r>,
) -> (Result<(), FaultKind>, String) {
    let html = Ty::of(TypeId(DescId::HTML.0));
    let plan = MarkupPlan {
        pieces: [piece].into(),
        document: false,
        signature: Signature::direct([Ty::of(TypeId(ty.0))], [html]),
        place: Place::new("park.ryo", 0, 0),
    };
    let markup = Markup::new(&plan, descs, &|_| None).unwrap();
    let (end, written) = markup.within(limit, descs, &One(v));
    (end.map_err(|fault| fault.kind), written)
}

#[test]
fn a_list_that_is_too_long_is_refused_before_it_is_written() {
    // Whatever is in the list, and in a list of lists as well.
    let mut b = DescBuilder::new();
    b.set_hooks(DescId::HTML, &HTML_HOOKS).unwrap();
    let opaque = [
        ("Path", CLASS, &PATH_HOOKS),
        ("Raw", OpaqueClass::Function, RAW_HOOKS),
    ];
    let [path, raw] = opaque.map(|(name, class, hooks)| {
        let id = b.add(name, Kind::Opaque { class });
        b.set_hooks(id, hooks).unwrap();
        id
    });
    let mut list = |elem| b.add("list", Kind::List { elem });
    let lists = [
        (DescId::STR, Escape::Text),
        (path, Escape::Text),
        (DescId::HTML, Escape::Markup),
        (raw, Escape::Raw),
    ];
    let lists = lists.map(|(leaf, escape)| {
        let one = list(TyRef::nullable(leaf));
        (leaf, escape, [one, list(TyRef::nullable(one))])
    });
    let classes = list(TyRef::of(DescId::STR));
    let descs = b.build().unwrap();

    let region = Region::new();
    {
        let mut host = RegionHost::new(&region, &descs);
        for (leaf, escape, types) in lists {
            let hole = || MarkupPiece::Content {
                operand: 0,
                escape,
                scale: None,
            };
            for ty in types {
                let fits = tens(&mut host, ty, leaf, 10);
                let (end, written) = run_within(100, &descs, hole(), ty, fits);
                assert_eq!((end, written.len()), (Ok(()), 100));
                let more = tens(&mut host, ty, leaf, 11);
                let end = run_within(100, &descs, hole(), ty, more);
                assert_eq!(end, (Err(FaultKind::Overflow), String::new()));
            }
        }
        // Classes have a blank between them, and the attribute is around them.
        let class = || MarkupPiece::Attribute {
            name: "class".into(),
            kind: AttributeKind::Class,
            value: HoleValue::Operand(0),
            scale: None,
        };
        let fits = tens(&mut host, classes, DescId::STR, 8);
        let (end, written) = run_within(100, &descs, class(), classes, fits);
        assert_eq!((end, written.len()), (Ok(()), 96));
        let more = tens(&mut host, classes, DescId::STR, 10);
        let end = run_within(100, &descs, class(), classes, more);
        assert_eq!(end, (Err(FaultKind::Overflow), " class=\"".into()));
        // 4 GiB in all, which as a number of four bytes would be nothing.
        let mib = new_str(&mut host.cx(), &"a".repeat(1 << 20)).unwrap();
        let mut all = NewObj::list(&mut host.cx(), &descs[classes], 4096).unwrap();
        (0..4096).for_each(|_| all.push(mib.clone()).unwrap());
        let piece = MarkupPiece::Content {
            operand: 0,
            escape: Escape::Text,
            scale: None,
        };
        let end = run_within(3 << 20, &descs, piece, classes, all.finish().unwrap());
        assert_eq!(end, (Err(FaultKind::Overflow), String::new()));
    }
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn a_list_is_not_counted_to_its_end_once_it_is_too_long() {
    // Three levels of 65536 times the same: to go through all of it would take
    // days.
    let mut b = DescBuilder::new();
    b.set_hooks(DescId::HTML, &HTML_HOOKS).unwrap();
    let mut types = vec![DescId::STR];
    for i in 0..3 {
        let elem = TyRef::of(types[i]);
        types.push(b.add("list", Kind::List { elem }));
    }
    let descs = b.build().unwrap();
    let region = Region::new();
    {
        let mut host = RegionHost::new(&region, &descs);
        let mut v = new_str(&mut host.cx(), "a").unwrap();
        for ty in &types[1..] {
            let mut list = NewObj::list(&mut host.cx(), &descs[*ty], 1 << 16).unwrap();
            (0..1 << 16).for_each(|_| list.push(v.clone()).unwrap());
            v = list.finish().unwrap();
        }
        let piece = MarkupPiece::Content {
            operand: 0,
            escape: Escape::Text,
            scale: None,
        };
        let end = run_within(100, &descs, piece, types[3], v);
        assert_eq!(end, (Err(FaultKind::Overflow), String::new()));
    }
    assert_eq!(region.stats().live(), 0);
}

// ── bodies that nobody here made ─────────────────────────────────────────────

/// A body with these bytes and so many slots: an empty `html` is in the first,
/// and nothing in the others.
fn forged<'r>(host: &mut RegionHost<'r>, bytes: &[u8], slots: usize) -> Owned<'r> {
    let mut cx = host.cx();
    let empty = page(&mut cx, "", &[]);
    let mut body = NewBody::new(&mut cx, &DESCS[DescId::HTML], slots, bytes.len()).unwrap();
    body.bytes_mut().copy_from_slice(bytes);
    if slots > 0 {
        body.set(0, empty).unwrap();
    }
    body.finish()
}

/// Reads all there is to read. It may find nothing, but must not panic.
fn read_all<'r>(cx: &mut NativeCx<'_, 'r>, v: &Owned<'r>, sound: &Owned<'r>) {
    let hash = |v: &Owned<'_>| {
        let mut hasher = DefaultHasher::new();
        let done = cmp::hash(&OwnerBodies, Item::Obj(v.val()), &mut hasher);
        done.map(|()| hasher.finish())
    };
    for (a, b) in [(v, sound), (sound, v), (v, v)] {
        // Whatever they are, they are one value for both or for neither.
        if let Ok(true) = cmp::eq(&OwnerBodies, Item::Obj(a.val()), Item::Obj(b.val())) {
            assert_eq!(hash(a), hash(b));
        }
    }
    let _ = hash(v);
    for form in [Form::Markup, Form::Json] {
        let nothing = |_: &mut NativeCx<'_, 'r>, _: &Owned<'r>, _: u32| InPlace::Nothing;
        drop(walk(cx, v.clone(), Output::new(), form, nothing));
    }
    let Some(read) = Html::of(v.val()) else {
        return;
    };
    let mut draft = Draft::with_capacity(0);
    if draft.html(read, v).is_ok() {
        drop(draft.finish(cx));
    }
    let _ = (read.whole(), read.is_document());
    let last = read.parts();
    for part in (0..=last.min(4)).chain([last, u32::MAX]) {
        let _ = (read.text(part), read.part(part), fallback(v, part));
        for i in [0, 1, 2, 7, u32::MAX] {
            let _ = argument(v, part, i);
        }
    }
}

#[test]
fn a_body_that_does_not_fit_together_is_no_panic() {
    inside(|region| {
        let mut host = host(region);
        let mut draft = Draft::with_capacity(0);
        draft.text("ab", Position::Content).unwrap();
        let spare = page(&mut host.cx(), "", &[]);
        let arguments = vec![
            Argument::Null,
            Argument::Scalar(Scalar::Int(5), ScalarKind::Int),
        ];
        draft
            .part(FuncId(1), "t.C", arguments, Some(spare))
            .unwrap();
        let sound = draft.finish(&mut host.cx()).unwrap();
        let bytes = sound.val().body_bytes().unwrap().to_vec();
        read_all(&mut host.cx(), &sound, &sound);

        // Each number of four bytes, whatever it is, and cut anywhere.
        for at in 0..=bytes.len() - 4 {
            for n in [0, 1, 2, 3, 28, 1 << 16, i32::MAX as u32, u32::MAX] {
                let mut bytes = bytes.clone();
                bytes[at..at + 4].copy_from_slice(&n.to_le_bytes());
                let v = forged(&mut host, &bytes, 1);
                read_all(&mut host.cx(), &v, &sound);
            }
        }
        for length in 0..bytes.len() {
            for cut in [&bytes[..length], &bytes[length..]] {
                let v = forged(&mut host, cut, 1);
                read_all(&mut host.cx(), &v, &sound);
            }
        }
    });
}

/// Random numbers (SplitMix64).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let n = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let n = (n ^ n >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        n ^ n >> 31
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[test]
fn a_body_of_random_bytes_is_no_panic() {
    // Numbers that nearly fit are the ones that lead anywhere, so most of these
    // are small, and most heads say no more than there is.
    let mut random = Random(1);
    let (mut read, mut with_parts) = (0, 0);
    inside(|region| {
        let mut host = host(region);
        let sound = page(&mut host.cx(), "a", &[1, 2]);
        let mut before = page(&mut host.cx(), "", &[]);
        for _ in 0..30_000 {
            let mut bytes = Vec::new();
            for _ in 0..random.below(40) {
                let n = match random.below(8) {
                    0 => random.next() as u32,
                    1 => u32::MAX - random.below(30) as u32,
                    2 => 24 * random.below(4) as u32,
                    _ => random.below(12) as u32,
                };
                bytes.extend(n.to_le_bytes());
            }
            bytes.extend((0..random.below(5)).map(|_| 0xe2));
            if random.below(4) > 0 && bytes.len() >= HEAD {
                let room = bytes.len() - HEAD;
                let parts = random.below(room / Record::SIZE + 1);
                let text = random.below(room - parts * Record::SIZE + 1);
                let head = body::head(random.below(2) == 0, parts as u32, text as u32);
                bytes[..HEAD].copy_from_slice(&head);
            }
            let v = forged(&mut host, &bytes, random.below(4));
            if let Some(html) = Html::of(v.val()) {
                read += 1;
                with_parts += u32::from(html.parts() > 0);
            }
            read_all(&mut host.cx(), &v, &sound);
            read_all(&mut host.cx(), &v, &before);
            before = v;
        }
    });
    assert!(read > 10_000 && with_parts > 5_000, "{read}, {with_parts}");
}

#[test]
fn a_text_that_is_no_utf_8_is_no_str() {
    inside(|region| {
        let mut host = host(region);
        // Two bytes of three; and `é` with a part in the middle of it.
        let cut = [&body::head(false, 0, 2)[..], &[0xe2, 0x80]].concat();
        let v = forged(&mut host, &cut, 0);
        let html = Html::of(v.val()).unwrap();
        assert_eq!((html.whole(), html.text(0)), (None, ""));
        let part = Record {
            place: 1,
            component: 1,
            rest: 0,
            arguments: 0,
            name: 1,
            slots: 0,
            fallback: false,
        };
        let head = body::head(false, 1, 2);
        let split = [&head[..], "é".as_bytes(), &part.bytes(), &[0xff]].concat();
        let v = forged(&mut host, &split, 0);
        let html = Html::of(v.val()).unwrap();
        assert_eq!([html.text(0), html.text(1)], ["", ""]);
        // Nor is its name one.
        assert_eq!(html.part(0), None);
    });
}

#[test]
fn a_body_that_cannot_be_read_is_malformed() {
    inside(|region| {
        let mut host = host(region);
        let sound = page(&mut host.cx(), "a", &[]);
        let desc = DescId::HTML;
        // Too short for its head; a text longer than all; more parts than fit.
        let short = vec![0; HEAD - 1];
        let long = [&body::head(false, 0, 2)[..], b"a"].concat();
        let parts = [&body::head(false, 1, 0)[..], &[0; Record::SIZE - 1]].concat();
        for bytes in [short, long, parts] {
            let v = forged(&mut host, &bytes, 1);
            assert!(Html::of(v.val()).is_none());
            let met = cmp::eq(&OwnerBodies, Item::Obj(sound.val()), Item::Obj(v.val()));
            assert_eq!(met, Err(CmpError::Malformed { desc }));
        }
    });
}

#[test]
fn a_table_without_the_hooks_has_no_html() {
    let descs = DescBuilder::new().build().unwrap();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let made = Draft::with_capacity(0).finish(&mut host.cx());
    let fault = made.unwrap_err();
    assert_eq!(fault.kind, FaultKind::Internal);
    assert_eq!(fault.message, "`html` was not given its hooks");
}
