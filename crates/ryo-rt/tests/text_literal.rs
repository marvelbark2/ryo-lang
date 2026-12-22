//! The value of a pattern literal (§6.7(4)): made, given to a native and
//! returned by one, released, copied to another region and frozen for every
//! worker; and all that refuses it, because it is neither data nor a
//! function nor a resource (T-RT-05).

#![forbid(unsafe_code)]

use std::hash::DefaultHasher;
use std::sync::LazyLock;

use ryo_rt::abi::testing::{RecordingEffects, TestHost};
use ryo_rt::abi::{
    Args, CallArg, Called, Effect, Failure, Fault, FaultKind, FormType, Item, Native, NativeCx,
    NativeSig, NewBody, NewObj, OpaqueType, Owned, Param, ParamForm, ResultForm, ResultShape,
    Results, Status, Val, Value, check_forms,
};
use ryo_rt::cmp::{self, CmpError};
use ryo_rt::desc::{
    DescBuilder, DescId, DescTable, FieldDecl, Kind, OpaqueClass, OwnerBodies, OwnerHooks, TyRef,
};
use ryo_rt::handle::{Resource, is_handle_desc, new_object};
use ryo_rt::layout::{Scalar, ScalarKind, Slot};
use ryo_rt::rc::{copy_out, make_unique};
use ryo_rt::region::{FrozenHeap, Region, RegionHost};
use ryo_rt::text::Pattern;
use ryo_rt::text::literal::{CLASS, Compiled, HOOKS, Patterns, new_regex};
use ryo_rt::text::value::new_str;

static REGEX: OpaqueType = OpaqueType::new("regex", CLASS).with_hooks(&HOOKS);
/// Another type of the same class whose body looks alike.
static ALIKE_HOOKS: OwnerHooks = OwnerHooks::slots();

struct Table {
    descs: DescTable,
    regex: DescId,
    alike: DescId,
    regexes: DescId,
    /// A record with a pattern and a list of them.
    rule: DescId,
    socket: DescId,
    /// A record of a rule and then a socket, which nothing can copy.
    served: DescId,
}

fn table() -> Table {
    let mut b = DescBuilder::new();
    let class = REGEX.class();
    let regex = b.add("Regex", Kind::Opaque { class });
    b.set_hooks(regex, REGEX.hooks().unwrap()).unwrap();
    let alike = b.add("Alike", Kind::Opaque { class });
    b.set_hooks(alike, &ALIKE_HOOKS).unwrap();
    let elem = TyRef::of(regex);
    let regexes = b.add("[Regex]", Kind::List { elem });
    let fields = [
        FieldDecl::new("name", TyRef::of(DescId::STR)),
        FieldDecl::new("pattern", TyRef::of(regex)),
        FieldDecl::new("others", TyRef::of(regexes)),
    ];
    let rule = b.add(
        "Rule",
        Kind::Record {
            fields: fields.into(),
            row_of: None,
        },
    );
    let class = OpaqueClass::Handle;
    let socket = b.add("Socket", Kind::Opaque { class });
    let fields = [
        FieldDecl::new("rule", TyRef::of(rule)),
        FieldDecl::new("socket", TyRef::of(socket)),
    ];
    let served = b.add(
        "Served",
        Kind::Record {
            fields: fields.into(),
            row_of: None,
        },
    );
    let descs = b.build().unwrap();
    Table {
        descs,
        regex,
        alike,
        regexes,
        rule,
        socket,
        served,
    }
}

/// The patterns of an image. Compiled once for all tests, because Miri takes
/// seconds for each.
static IMAGE: LazyLock<[Pattern; 3]> =
    LazyLock::new(|| ["[a-z]+", "[0-9]+", "(x)(y)?"].map(|p| Pattern::new(p).unwrap()));

/// The patterns of an image as its one worker has them.
fn patterns() -> Patterns {
    Patterns::new(&*IMAGE)
}

/// A rule that holds pattern 0, and in its list patterns 1 and 0, the
/// latter shared: five objects.
fn rule<'r>(cx: &mut NativeCx<'_, 'r>, t: &'r Table) -> Owned<'r> {
    let regex = &t.descs[t.regex];
    let first = new_regex(cx, regex, 0).unwrap();
    let mut others = NewObj::list(cx, &t.descs[t.regexes], 2).unwrap();
    others.push(new_regex(cx, regex, 1).unwrap()).unwrap();
    others.push(first.clone()).unwrap();
    let others = others.finish().unwrap();
    let name = new_str(cx, "slug").unwrap();
    let mut rule = NewObj::fields(cx, &t.descs[t.rule]).unwrap();
    rule.set(0, name).unwrap();
    rule.set(1, first).unwrap();
    rule.set(2, others).unwrap();
    rule.finish().unwrap()
}

/// The patterns that a rule holds.
fn patterns_of(rule: Val<'_>) -> [Val<'_>; 3] {
    fn object(v: Val<'_>, i: usize) -> Val<'_> {
        v.field(i).unwrap().as_obj().unwrap()
    }
    let others = object(rule, 2);
    let nth = |i| others.list_get(i).unwrap().as_obj().unwrap();
    [object(rule, 1), nth(0), nth(1)]
}

/// Checks that a rule works in a turn whose context is `cx`: each of its
/// patterns is the one it was made for.
fn works(cx: &NativeCx<'_, '_>, rule: Val<'_>) {
    let found = patterns_of(rule).map(|p| Compiled::of(cx, p).unwrap());
    assert_eq!(found.each_ref().map(|p| p.as_str()), WANT);
    assert!(found[0].matches("abc") && !found[0].matches("12"));
    assert_eq!(found[1].find("ab 12").unwrap().start, 3);
}

const WANT: [&str; 3] = ["[a-z]+", "[0-9]+", "[a-z]+"];

#[test]
fn a_literal_finds_its_compiled_pattern_6_7_4() {
    let t = table();
    let region = Region::new();
    let mut host = TestHost::over(&region, &t.descs).with_service(patterns());
    let mut cx = NativeCx::new(&mut host);
    let v = rule(&mut cx, &t);
    works(&cx, v.val());

    // It outlives the value, and the context can be used meanwhile.
    let one = new_regex(&mut cx, &t.descs[t.regex], 2).unwrap();
    let compiled = Compiled::of(&cx, one.val()).unwrap();
    drop(one);
    let m = compiled.find("axy").unwrap();
    let text = new_str(&mut cx, m.text).unwrap();
    assert_eq!(text.val().str(), Some("xy"));
    drop((v, text));
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn it_is_no_data_and_no_handle_of_this_crate_6_1() {
    let t = table();
    assert_eq!(CLASS, OpaqueClass::Function);
    assert!(!is_handle_desc(&t.descs[t.regex]));
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let [a, b] = [0, 0].map(|i| new_regex(&mut cx, &t.descs[t.regex], i).unwrap());
    let lists = [&a, &b].map(|v| {
        let mut list = NewObj::list(&mut cx, &t.descs[t.regexes], 1).unwrap();
        list.push(v.clone()).unwrap();
        list.finish().unwrap()
    });
    for (a, b) in [(&a, &a), (&a, &b), (&lists[0], &lists[1])] {
        let (a, b) = (Item::Obj(a.val()), Item::Obj(b.val()));
        let equal = cmp::eq(&OwnerBodies, a, b);
        assert!(matches!(equal, Err(CmpError::NotData { .. })), "{equal:?}");
        let order = cmp::cmp(&OwnerBodies, a, b);
        assert!(matches!(order, Err(CmpError::NotData { .. })), "{order:?}");
        let hash = cmp::hash(&OwnerBodies, a, &mut DefaultHasher::new());
        assert!(matches!(hash, Err(CmpError::NotData { .. })), "{hash:?}");
    }
}

/// `matches(s, re)` (§26.4).
struct MatchesNative;

impl Native for MatchesNative {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::new(Slot::REF), Param::new(Slot::REF)],
        ResultShape::Value(Slot::scalar(ScalarKind::Bool)),
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let text = args.val(0).unwrap().str().unwrap();
        match Compiled::of(cx, args.val(1).unwrap()) {
            Ok(re) => {
                out.put_scalar(Scalar::Bool(re.matches(text))).unwrap();
                Status::Done
            }
            Err(fault) => cx.fail(Failure::Fault(fault)),
        }
    }
}

/// Returns its argument, which may be null.
struct Same;

impl Native for Same {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::new(Slot::NULLABLE_REF)],
        ResultShape::Value(Slot::NULLABLE_REF),
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let put = match args.own(0) {
            Some(v) => out.put(v),
            None => out.put_null(),
        };
        match put {
            Ok(()) => Status::Done,
            Err(e) => cx.fault(FaultKind::Internal, e.to_string()),
        }
    }
}

#[test]
fn natives_take_one_and_return_one_26_4() {
    let t = table();
    let region = Region::new();
    let mut host = TestHost::over(&region, &t.descs).with_service(patterns());
    let mut cx = NativeCx::new(&mut host);
    let v = new_regex(&mut cx, &t.descs[t.regex], 0).unwrap();
    let [word, number] = ["abc", "12"].map(|s| new_str(&mut cx, s).unwrap());

    for (text, whole) in [(&word, true), (&number, false)] {
        let args = [CallArg::owned(text), CallArg::owned(&v)];
        let found = cx.call_native::<MatchesNative>(&args, None).unwrap();
        assert!(matches!(found, Called::Done(Value::Scalar(Scalar::Bool(b))) if b == whole));
    }

    let same = cx.call_native::<Same>(&[CallArg::owned(&v)], Some(t.regex));
    match same.unwrap() {
        Called::Done(Value::Obj(same)) => {
            assert_eq!(Compiled::of(&cx, same.val()).unwrap().as_str(), WANT[0]);
        }
        other => panic!("{other:?}"),
    }
    let null = cx.call_native::<Same>(&[CallArg::null()], Some(t.regex));
    assert!(matches!(null, Ok(Called::Done(Value::Null))), "{null:?}");
    // Neither is a pattern text nor text a pattern.
    for (given, result) in [(&word, t.regex), (&v, DescId::STR)] {
        let r = cx.call_native::<Same>(&[CallArg::owned(given)], Some(result));
        assert!(matches!(r, Ok(Called::Failed(_))), "{r:?}");
    }

    // What a signature of the manifest asks of these two natives.
    let slot = |nullable| FormType::Slot(t.descs[t.regex].slot(nullable));
    let text = FormType::Slot(t.descs[DescId::STR].slot(false));
    let truth = FormType::Slot(Slot::scalar(ScalarKind::Bool));
    check_forms(
        &[text, slot(false)].map(ParamForm::Ordinary),
        ResultForm::Value(truth),
        &MatchesNative::SIG,
    )
    .unwrap();
    check_forms(
        &[ParamForm::Ordinary(slot(true))],
        ResultForm::Value(slot(true)),
        &Same::SIG,
    )
    .unwrap();
    drop((v, word, number));
    assert_eq!(region.stats().live(), 0);
}

/// Its class is that of functions, but it is none.
#[test]
fn it_is_neither_called_nor_held_until_the_commit() {
    let t = table();
    let region = Region::new();
    let mut host = TestHost::over(&region, &t.descs)
        .with_service(patterns())
        .with_effects(RecordingEffects::new());
    let mut cx = NativeCx::new(&mut host);
    let v = new_regex(&mut cx, &t.descs[t.regex], 0).unwrap();
    assert!(cx.call_fn(CallArg::owned(&v), &[]).is_err());
    for effect in [Effect::AfterCommit, Effect::AfterResponse] {
        assert!(cx.record_effect(effect(v.clone())).is_err());
    }
    assert_eq!((region.stats().live(), v.val().count()), (1, 1));
}

#[test]
fn it_is_released_copied_out_and_made_unique_without_a_leak() {
    let t = table();
    let (outer, inner) = (Region::new(), Region::new());
    let to = RegionHost::new(&outer, &t.descs);
    let mut host = TestHost::over(&inner, &t.descs).with_service(patterns());
    let mut cx = NativeCx::new(&mut host);
    let v = rule(&mut cx, &t);
    assert_eq!(inner.stats().live(), 5);

    let copy = copy_out(v.val(), &to, &[]).unwrap();
    assert_eq!(outer.stats().live(), 5, "what was shared is shared");
    works(&cx, copy.val());

    // A shared value is copied, one held once is changed where it is.
    let own = make_unique(&mut cx, v.clone()).unwrap();
    assert_eq!(inner.stats().live(), 6);
    drop(own);
    let one = new_regex(&mut cx, &t.descs[t.regex], 1).unwrap();
    let (shared, live) = (one.clone(), inner.stats().live());
    let own = make_unique(&mut cx, shared).unwrap().into_owned();
    assert_eq!(inner.stats().live(), live + 1);
    for p in [&one, &own] {
        assert_eq!(Compiled::of(&cx, p.val()).unwrap().as_str(), "[0-9]+");
    }

    drop((one, own, v));
    assert_eq!(inner.stats().live(), 0);
    works(&cx, copy.val());
    drop(copy);
    assert_eq!(outer.stats().live(), 0);
}

struct Quiet;

impl Resource for Quiet {
    fn close(self: Box<Self>) {}
}

#[test]
fn a_copy_that_fails_behind_one_gives_everything_back() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let rule = rule(&mut host.cx(), &t);
    let socket = new_object(&host, &t.descs[t.socket], Box::new(Quiet)).unwrap();
    let mut served = NewObj::fields(&mut host.cx(), &t.descs[t.served]).unwrap();
    served.set(0, rule.clone()).unwrap();
    served.set(1, socket).unwrap();
    let served = served.finish().unwrap();
    let counts = || patterns_of(rule.val()).map(|p| p.count());
    let before = (region.stats().live(), rule.val().count(), counts());

    let outer = Region::new();
    let to = RegionHost::new(&outer, &t.descs);
    assert!(copy_out(served.val(), &to, &[]).is_err());
    assert_eq!(outer.stats().live(), 0);
    let heap = FrozenHeap::new(&t.descs);
    assert!(heap.freeze(served.val()).is_err());
    assert_eq!(
        (region.stats().live(), rule.val().count(), counts()),
        before
    );
    drop((served, rule));
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn a_frozen_one_is_used_by_several_workers() {
    let t = table();
    let heap = FrozenHeap::new(&t.descs);
    let shared = {
        let region = Region::new();
        let mut host = RegionHost::new(&region, &t.descs);
        let v = rule(&mut host.cx(), &t);
        let frozen = heap.freeze(v.val()).unwrap();
        drop(v);
        assert_eq!(region.stats().live(), 0);
        frozen
    };
    assert_eq!(heap.objects(), 5);
    std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| {
                let region = Region::new();
                let mut host = TestHost::over(&region, &t.descs).with_service(patterns());
                let cx = NativeCx::new(&mut host);
                works(&cx, shared.val());
                let kept = Compiled::of(&cx, patterns_of(shared.val())[1]).unwrap();
                assert!(kept.matches("007"));
                assert_eq!(region.stats().live(), 0);
            });
        }
    });
}

/// Under `ryo dev` a new image can be loaded while turns of the old one
/// still run. Both number their patterns from 0.
#[test]
fn one_of_another_image_is_the_fault_internal() {
    let (old, new) = (table(), table());
    let region = Region::new();
    let mut old_host = TestHost::over(&region, &old.descs).with_service(patterns());
    let v = new_regex(&mut NativeCx::new(&mut old_host), &old.descs[old.regex], 0).unwrap();
    let mut new_host = TestHost::over(&region, &new.descs).with_service(patterns());
    let mut cx = NativeCx::new(&mut new_host);
    let used = Compiled::of(&cx, v.val()).map(|_| ()).unwrap_err();
    let made = new_regex(&mut cx, &old.descs[old.regex], 0).map(|_| ());
    for fault in [used, made.unwrap_err()] {
        assert_eq!(fault.kind, FaultKind::Internal);
    }
}

#[test]
fn what_is_no_pattern_of_the_image_is_the_fault_internal() {
    let t = table();
    let region = Region::new();
    let refused = |r: Result<_, Fault>, why: &str| {
        let fault = r.map(|_: Compiled| ()).unwrap_err();
        assert_eq!(fault.kind, FaultKind::Internal);
        assert_eq!(fault.message, why);
    };

    // A turn without the service.
    let mut bare = TestHost::over(&region, &t.descs);
    let mut cx = NativeCx::new(&mut bare);
    let v = new_regex(&mut cx, &t.descs[t.regex], 0).unwrap();
    refused(Compiled::of(&cx, v.val()), "the turn carries no patterns");
    drop(v);

    let mut host = TestHost::over(&region, &t.descs).with_service(patterns());
    let mut cx = NativeCx::new(&mut host);
    for index in [3, u32::MAX] {
        let v = new_regex(&mut cx, &t.descs[t.regex], index).unwrap();
        refused(Compiled::of(&cx, v.val()), "the image has no such pattern");
    }

    // A value of another type, one with the same body included, and a value
    // of this type with another body.
    let text = new_str(&mut cx, "[a-z]+").unwrap();
    let mut alike = NewBody::new(&mut cx, &t.descs[t.alike], 0, 4).unwrap();
    alike.bytes_mut().fill(0);
    let others = [0, 3, 5, 8].map(|n| NewBody::new(&mut cx, &t.descs[t.regex], 0, n).unwrap());
    for v in [text, alike.finish()]
        .into_iter()
        .chain(others.map(NewBody::finish))
    {
        refused(Compiled::of(&cx, v.val()), "not a pattern");
    }
    for desc in [t.alike, DescId::STR, t.rule] {
        let fault = new_regex(&mut cx, &t.descs[desc], 0).unwrap_err();
        assert_eq!(fault.kind, FaultKind::Internal);
    }
    assert_eq!(region.stats().live(), 0);
}
