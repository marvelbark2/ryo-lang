//! A type whose body its own module defines, written without `unsafe`: its
//! objects are released, copied out, frozen, changed after a copy, compared,
//! hashed and written as any other value's.
//!
//! Three types stand for the ones the standard library will have. `Tree` is
//! an opaque data type: a tag in its bytes, and any data values in its
//! slots. `Note` has the same body and a written form besides, so it goes
//! through every hook. The built-in `html` is given the hooks of a page:
//! text and deferred parts, which are rendered where they stand (§14.7(2)).

#![forbid(unsafe_code)]

use core::future::{Future, poll_fn};
use core::hash::Hasher;
use core::pin::pin;
use core::task::{Context, Poll, Waker};
use std::cell::RefCell;
use std::hash::DefaultHasher;
use std::rc::Rc;

use ryo_rt::abi::testing::{TestHost, TestReply};
use ryo_rt::abi::{
    CallArg, Called, Completion, Failure, Fault, FaultKind, Item, NativeCx, NewBody, NewObj,
    Output, Owned, Val, Value, WriteError, WriteNext, WriteStep,
};
use ryo_rt::cmp::{self, Bodies, CmpError, EqStep, HashStep, MapCursor, NoBodies};
use ryo_rt::desc::{
    DescBuilder, DescError, DescId, DescTable, FieldDecl, Format, HooksRefused, Kind, OpaqueClass,
    OwnerBodies, OwnerHooks, Ret, TyRef,
};
use ryo_rt::rc::{CopyError, copy_out, make_unique};
use ryo_rt::region::{FrozenHeap, Region, RegionHost};

/// How deep a chain of values goes that must cost no native stack.
const DEEP: usize = if cfg!(miri) { 2_000 } else { 200_000 };

// The hooks of `Tree`.

fn tree_equal<'v>(a: Val<'v>, b: Val<'v>, at: &mut MapCursor) -> Result<EqStep<'v>, CmpError> {
    let slots = |v: Val<'v>| v.body_slots().unwrap();
    if at.state[0] == 0 && (a.body_bytes() != b.body_bytes() || slots(a) != slots(b)) {
        return Ok(EqStep::Differ);
    }
    let i = at.state[0] as usize;
    at.state[0] += 1;
    Ok(match (a.body_slot(i), b.body_slot(i)) {
        (Some(x), Some(y)) => EqStep::Nested(x, y),
        _ => EqStep::Equal,
    })
}

fn tree_hash<'v>(
    a: Val<'v>,
    at: &mut MapCursor,
    h: &mut dyn Hasher,
) -> Result<HashStep<'v>, CmpError> {
    if at.state[0] == 0 {
        h.write(a.body_bytes().unwrap());
        h.write_usize(a.body_slots().unwrap());
    }
    let i = at.state[0] as usize;
    at.state[0] += 1;
    Ok(a.body_slot(i).map_or(HashStep::Done, HashStep::Nested))
}

const TREE: OwnerHooks = OwnerHooks::slots().with_equality(tree_equal, tree_hash);
static TREE_HOOKS: OwnerHooks = TREE;

// The hooks of `Note`: those of `Tree`, and a write.

/// A note with this tag panics when it is written, and one with the next
/// when its write goes on after a wait.
const PANICS_AT_ONCE: &[u8] = b"panics at once";
const PANICS_LATER: &[u8] = b"panics later";
/// These leave something in their context, which a write may not, and go on,
/// fail or panic all the same. Each gives the note's count to what is then
/// dropped.
const LEAVES_A_FAILURE: &[u8] = b"leaves a failure and waits";
const LEAVES_A_FUTURE: &[u8] = b"leaves a future and is done";
const LEAVES_AND_FAILS: &[u8] = b"leaves a future and fails";
const LEAVES_AND_PANICS: &[u8] = b"leaves a future and panics";

/// `["tag",part,...]`, a part being a text, `null` or a note. The notes that
/// are begun wait on a list, not on the native stack.
fn note_write<'r>(
    cx: &mut NativeCx<'_, 'r>,
    note: Owned<'r>,
    format: Format,
    mut out: Output,
) -> WriteStep<'r> {
    if format != Format::Json {
        return WriteStep::NoForm(out);
    }
    match note.val().body_bytes().unwrap() {
        PANICS_AT_ONCE => panic!("a write that panics"),
        PANICS_LATER => {
            return WriteStep::wait(async move {
                pause().await;
                WriteNext::new(move |_| panic!("the rest of {} panics", show(note.val())))
            });
        }
        LEAVES_A_FAILURE => {
            let _ = cx.fault(FaultKind::Overflow, "left behind");
            return WriteStep::wait(async move {
                WriteNext::new(move |_| {
                    drop(note);
                    WriteStep::Done(out)
                })
            });
        }
        tag @ (LEAVES_A_FUTURE | LEAVES_AND_FAILS | LEAVES_AND_PANICS) => {
            let how = tag.to_vec();
            let _ = cx.wait(Box::pin(async move { Completion::Ready(Value::Obj(note)) }));
            return match &how[..] {
                LEAVES_A_FUTURE => WriteStep::Done(out),
                LEAVES_AND_FAILS => WriteStep::Failed(Failure::Fault(Fault::new(
                    FaultKind::Expectation,
                    "its own failure",
                ))),
                _ => panic!("a write that panics"),
            };
        }
        _ => {}
    }
    let begin = |out: &mut Output, v: &Owned<'r>| {
        out.push_str("[\"");
        escape(
            out,
            core::str::from_utf8(v.val().body_bytes().unwrap()).unwrap(),
        );
        out.push_str("\"");
    };
    begin(&mut out, &note);
    let mut begun = vec![(note, 0)];
    while let Some((v, i)) = begun.last_mut() {
        if *i == v.val().body_slots().unwrap() {
            out.push_str("]");
            begun.pop();
            continue;
        }
        let part = v.own_body_slot(*i);
        *i += 1;
        out.push_str(",");
        let Some(part) = part else {
            out.push_str("null");
            continue;
        };
        if let Some(text) = part.val().str() {
            out.push_str("\"");
            escape(&mut out, text);
            out.push_str("\"");
        } else {
            begin(&mut out, &part);
            begun.push((part, 0));
        }
    }
    WriteStep::Done(out)
}

static NOTE_HOOKS: OwnerHooks = TREE.with_write(note_write);

// The hooks of a page.

fn page_write<'r>(
    cx: &mut NativeCx<'_, 'r>,
    page: Owned<'r>,
    format: Format,
    mut out: Output,
) -> WriteStep<'r> {
    if format != Format::Json {
        return WriteStep::NoForm(out);
    }
    out.push_str("\"");
    page_parts(cx, page, 0, out)
}

/// Writes the parts from `first` on, and the closing quote.
fn page_parts<'r>(
    cx: &mut NativeCx<'_, 'r>,
    page: Owned<'r>,
    first: usize,
    mut out: Output,
) -> WriteStep<'r> {
    for i in first..page.val().body_slots().unwrap() {
        let part = page.own_body_slot(i).unwrap();
        if let Some(text) = part.val().str() {
            escape(&mut out, text);
            continue;
        }
        match cx.call_fn(CallArg::owned(&part), &[]) {
            Ok(Called::Done(v)) => rendered(&mut out, &v),
            Ok(Called::Failed(f)) => return WriteStep::Failed(f),
            Ok(Called::Waiting(call)) => {
                return WriteStep::wait(async move {
                    let resumed = call.wait().await;
                    WriteNext::new(move |cx| match cx.resume(resumed) {
                        Called::Done(v) => {
                            rendered(&mut out, &v);
                            page_parts(cx, page, i + 1, out)
                        }
                        Called::Failed(f) => WriteStep::Failed(f),
                        Called::Waiting(_) => panic!("a resumed call does not wait"),
                    })
                });
            }
            Err(e) => panic!("{e}"),
        }
    }
    out.push_str("\"");
    WriteStep::Done(out)
}

fn rendered(out: &mut Output, v: &Value<'_>) {
    let Value::Obj(o) = v else { panic!("a text") };
    escape(out, o.val().str().unwrap());
}

fn escape(out: &mut Output, text: &str) {
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c => out.push_str(c.encode_utf8(&mut [0; 4])),
        }
    }
}

static PAGE_HOOKS: OwnerHooks = OwnerHooks::slots().with_write(page_write);

// A type compared in constant time, whose owner forgets that its hash must
// tell nothing, and one that hands nested values back.

fn pin_equal<'v>(a: Val<'v>, b: Val<'v>, _: &mut MapCursor) -> Result<EqStep<'v>, CmpError> {
    let (a, b) = (a.body_bytes().unwrap(), b.body_bytes().unwrap());
    // Every byte is read, wherever the first difference lies.
    let differ = a
        .iter()
        .zip(b)
        .fold(a.len() ^ b.len(), |d, (x, y)| d | usize::from(x ^ y));
    Ok(if differ == 0 {
        EqStep::Equal
    } else {
        EqStep::Differ
    })
}

fn pin_hash<'v>(
    a: Val<'v>,
    _: &mut MapCursor,
    h: &mut dyn Hasher,
) -> Result<HashStep<'v>, CmpError> {
    h.write(a.body_bytes().unwrap());
    Ok(HashStep::Done)
}

static PIN_HOOKS: OwnerHooks = OwnerHooks::slots().with_equality(pin_equal, pin_hash);
static NESTED_PIN_HOOKS: OwnerHooks = TREE;

/// The ids of the types of these tests.
struct Ids {
    tree: DescId,
    note: DescId,
    pin: DescId,
    nested_pin: DescId,
    /// An opaque data type without hooks.
    bare: DescId,
    /// A handle type.
    socket: DescId,
    trees: DescId,
    holder: DescId,
    deferred: DescId,
}

/// The table with every hook set.
struct Table {
    descs: DescTable,
    ids: Ids,
}

impl core::ops::Deref for Table {
    type Target = Ids;

    fn deref(&self) -> &Ids {
        &self.ids
    }
}

fn opaque(encodable: bool, constant_time: bool) -> Kind {
    Kind::Opaque {
        class: OpaqueClass::Data {
            encodable,
            constant_time,
        },
    }
}

/// The types, without hooks.
fn builder() -> (DescBuilder, Ids) {
    let mut b = DescBuilder::new();
    let tree = b.add("Tree", opaque(true, false));
    let note = b.add("Note", opaque(true, false));
    let pin = b.add("Pin", opaque(false, true));
    let nested_pin = b.add("NestedPin", opaque(false, true));
    let bare = b.add("Bare", opaque(true, false));
    let socket = b.add(
        "Socket",
        Kind::Opaque {
            class: OpaqueClass::Handle,
        },
    );
    let trees = b.add(
        "[Tree]",
        Kind::List {
            elem: TyRef::of(tree),
        },
    );
    let holder = b.add(
        "Holder",
        Kind::Record {
            fields: [
                FieldDecl::new("tree", TyRef::of(tree)),
                FieldDecl::new("page", TyRef::nullable(DescId::HTML)),
            ]
            .into(),
            row_of: None,
        },
    );
    let f = b.add(
        "() -> str",
        Kind::Function {
            params: [].into(),
            result: Ret::Value(TyRef::of(DescId::STR)),
        },
    );
    let deferred = b.add(
        "a deferred part",
        Kind::Closure {
            function: f,
            captures: [].into(),
        },
    );
    (
        b,
        Ids {
            tree,
            note,
            pin,
            nested_pin,
            bare,
            socket,
            trees,
            holder,
            deferred,
        },
    )
}

fn table() -> Table {
    let (mut b, t) = builder();
    b.set_hooks(t.tree, &TREE_HOOKS).unwrap();
    b.set_hooks(t.note, &NOTE_HOOKS).unwrap();
    b.set_hooks(t.pin, &PIN_HOOKS).unwrap();
    b.set_hooks(t.nested_pin, &NESTED_PIN_HOOKS).unwrap();
    b.set_hooks(DescId::HTML, &PAGE_HOOKS).unwrap();
    Table {
        descs: b.build().unwrap(),
        ids: t,
    }
}

fn body<'r>(
    cx: &mut NativeCx<'_, 'r>,
    id: DescId,
    slots: Vec<Option<Owned<'r>>>,
    bytes: &[u8],
) -> Owned<'r> {
    let descs = cx.descs();
    let mut b = NewBody::new(cx, &descs[id], slots.len(), bytes.len()).unwrap();
    for (i, v) in slots.into_iter().enumerate() {
        if let Some(v) = v {
            b.set(i, v).unwrap();
        }
    }
    b.bytes_mut().copy_from_slice(bytes);
    b.finish()
}

fn text<'r>(cx: &mut NativeCx<'_, 'r>, s: &str) -> Owned<'r> {
    let descs = cx.descs();
    NewObj::byte_string(cx, &descs[DescId::STR], s.as_bytes()).unwrap()
}

/// `Tree("root", ["a text", null, Tree("leaf", ["deep"])])`.
fn sample<'r>(cx: &mut NativeCx<'_, 'r>, t: &Table) -> Owned<'r> {
    let deep = text(cx, "deep");
    let leaf = body(cx, t.tree, vec![Some(deep)], b"leaf");
    let a = text(cx, "a text");
    body(cx, t.tree, vec![Some(a), None, Some(leaf)], b"root")
}

fn show(v: Val<'_>) -> String {
    if let Some(s) = v.str() {
        return format!("{s:?}");
    }
    let tag = String::from_utf8_lossy(v.body_bytes().unwrap()).into_owned();
    let parts: Vec<String> = (0..v.body_slots().unwrap())
        .map(|i| match v.body_slot(i).unwrap() {
            Item::Obj(o) => show(o),
            other => format!("{other:?}"),
        })
        .collect();
    format!("{tag}[{}]", parts.join(", "))
}

const SAMPLE: &str = r#"root["a text", Null, leaf["deep"]]"#;

fn hash(v: Val<'_>) -> Result<u64, CmpError> {
    let mut h = DefaultHasher::new();
    cmp::hash(&OwnerBodies, Item::Obj(v), &mut h)?;
    Ok(h.finish())
}

fn equal(a: Val<'_>, b: Val<'_>) -> Result<bool, CmpError> {
    cmp::eq(&OwnerBodies, Item::Obj(a), Item::Obj(b))
}

#[test]
fn a_body_reads_as_it_was_built_and_leaves_nothing() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let v = sample(&mut cx, &t);
    assert_eq!(show(v.val()), SAMPLE);
    assert_eq!(v.val().body_slot(3).map(|_| ()), None);
    assert!(v.own_body_slot(1).is_none());
    assert_eq!(region.stats().live(), 4);

    // A part held elsewhere lives on.
    let leaf = v.own_body_slot(2).unwrap();
    drop(v);
    assert_eq!(region.stats().live(), 2);
    assert_eq!(show(leaf.val()), r#"leaf["deep"]"#);
    drop(leaf);
    assert_eq!(region.stats().live(), 0);

    // A string has no such body.
    let s = text(&mut cx, "s");
    assert_eq!((s.val().body_slots(), s.val().body_bytes()), (None, None));
    drop(s);

    // One dropped unfinished, with a slot written and one not.
    let descs = &t.descs;
    let mut b = NewBody::new(&mut cx, &descs[t.tree], 2, 5).unwrap();
    let (a, again, past) = (
        text(&mut cx, "a"),
        text(&mut cx, "again"),
        text(&mut cx, "past"),
    );
    b.set(0, a).unwrap();
    assert_eq!(b.set(0, again), Err(WriteError::AlreadySet));
    assert_eq!(b.set(2, past), Err(WriteError::NoSuchField));
    assert_eq!(region.stats().live(), 2);
    drop(b);
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn only_a_type_declared_for_it_gets_such_a_body() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    for id in [
        t.bare,
        t.socket,
        t.trees,
        t.holder,
        DescId::STR,
        DescId::JSON,
        DescId::INT,
    ] {
        let e = NewBody::new(&mut cx, &t.descs[id], 0, 0).unwrap_err();
        assert_eq!(e, WriteError::WrongBody, "{}", t.descs[id].name());
    }
    // More than a `u32` counts, before anything is allocated.
    for (slots, bytes) in [(1 << 32, 0), (0, 1 << 32), (usize::MAX, usize::MAX)] {
        let e = NewBody::new(&mut cx, &t.descs[t.tree], slots, bytes).unwrap_err();
        assert_eq!(e, WriteError::TooLong);
    }
    assert_eq!(region.stats().allocated, 0);
    // The empty body, and lengths that do not fill the last word.
    for (slots, len) in [(0, 0), (0, 1), (3, 7), (1, 8), (2, 9)] {
        let v = body(&mut cx, t.tree, vec![None; slots], &vec![b'x'; len]);
        assert_eq!(v.val().body_slots(), Some(slots));
        assert_eq!(v.val().body_bytes().unwrap(), vec![b'x'; len]);
    }
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn a_nested_value_is_released_with_what_holds_it() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let mut list = NewObj::list(&mut cx, &t.descs[t.trees], 3).unwrap();
    for _ in 0..3 {
        let v = sample(&mut cx, &t);
        list.push(v).unwrap();
    }
    let list = list.finish().unwrap();
    let mut holder = NewObj::fields(&mut cx, &t.descs[t.holder]).unwrap();
    holder.set(0, list.own_elem(1).unwrap()).unwrap();
    let words = text(&mut cx, "words");
    let page = body(&mut cx, DescId::HTML, vec![Some(words)], b"");
    holder.set(1, page).unwrap();
    let holder = holder.finish().unwrap();
    let in_list = body(&mut cx, t.tree, vec![Some(list), Some(holder)], b"");
    assert_eq!(region.stats().live(), 1 + 1 + 12 + 1 + 2);
    drop(in_list);
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn a_very_long_chain_costs_no_native_stack() {
    let t = table();
    let region = Region::new();
    let other = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let to = RegionHost::new(&other, &t.descs);
    let mut cx = host.cx();
    let mut chains = Vec::new();
    for last in ["end", "end", "END"] {
        let mut v = text(&mut cx, last);
        for _ in 0..DEEP {
            v = body(&mut cx, t.tree, vec![Some(v)], b"");
        }
        chains.push(v);
    }
    let copy = copy_out(chains[0].val(), &to, &[]).unwrap();
    assert_eq!(other.stats().live(), DEEP as u64 + 1);
    let heap = FrozenHeap::new(&t.descs);
    let frozen = heap.freeze(chains[0].val()).unwrap();
    assert!(equal(chains[0].val(), chains[1].val()).unwrap());
    assert!(equal(copy.val(), frozen.val()).unwrap());
    assert!(!equal(chains[0].val(), chains[2].val()).unwrap());
    assert_eq!(
        hash(chains[0].val()).unwrap(),
        hash(chains[1].val()).unwrap()
    );
    drop(copy);
    drop(chains);
    assert_eq!((region.stats().live(), other.stats().live()), (0, 0));
}

#[test]
fn a_shared_value_is_copied_before_it_changes() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let v = sample(&mut cx, &t);
    let kept = v.clone();
    let a = v.own_body_slot(0).unwrap();
    assert_eq!(a.val().count(), 2);

    let own = make_unique(&mut cx, v).unwrap();
    assert!(!own.val().ptr_eq(kept.val()));
    assert_eq!((own.val().count(), kept.val().count()), (1, 1));
    assert_eq!(show(own.val()), SAMPLE);
    assert_eq!(a.val().count(), 3, "the copy holds what the value holds");
    assert_eq!(region.stats().live(), 5, "one level is copied");
    drop(kept);
    assert_eq!(show(own.val()), SAMPLE);

    // Held once, it stays where it is.
    let at = own.val().as_ptr();
    let own = make_unique(&mut cx, own.into_owned()).unwrap();
    assert_eq!(own.val().as_ptr(), at);
    drop((own, a));
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn a_value_is_copied_out_with_its_sharing() {
    let t = table();
    let (region, other) = (Region::new(), Region::new());
    let mut host = RegionHost::new(&region, &t.descs);
    let to = RegionHost::new(&other, &t.descs);
    let copy = {
        let mut cx = host.cx();
        let leaf = sample(&mut cx, &t);
        let twice = vec![Some(leaf.clone()), None, Some(leaf)];
        let v = body(&mut cx, t.tree, twice, b"twice");
        copy_out(v.val(), &to, &[]).unwrap()
    };
    assert_eq!(region.stats().live(), 0);
    drop(region);
    assert_eq!(show(copy.val()), format!("twice[{SAMPLE}, Null, {SAMPLE}]"));
    assert_eq!(other.stats().live(), 5, "a shared part is copied once");
    assert_eq!(copy.own_body_slot(0).unwrap().val().count(), 3);

    // What is there already is kept, and what holds it is made anew.
    let again = copy_out(copy.val(), &to, &[]).unwrap();
    assert!(again.val().ptr_eq(copy.val()));
    drop((copy, again));
    assert_eq!(other.stats().live(), 0);
}

#[test]
fn a_frozen_value_is_read_by_several_workers() {
    let t = table();
    let heap = FrozenHeap::new(&t.descs);
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let v = sample(&mut cx, &t);
    let shared = heap.freeze(v.val()).unwrap();
    assert_eq!(heap.objects(), 4);
    let want = hash(v.val()).unwrap();
    std::thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| {
                assert_eq!(show(shared.val()), SAMPLE);
                assert_eq!(hash(shared.val()).unwrap(), want);
                // Held by a region's value, and given back.
                let region = Region::new();
                let mut host = RegionHost::new(&region, &t.descs);
                let mut cx = host.cx();
                let holds = body(&mut cx, t.tree, vec![Some(shared.owned())], b"");
                drop(holds);
                assert_eq!(region.stats().live(), 0);
            });
        }
    });
    assert!(equal(v.val(), shared.val()).unwrap());
}

#[test]
fn a_copy_that_fails_half_way_gives_back_what_it_built() {
    let t = table();
    let (region, other) = (Region::new(), Region::new());
    let mut host = RegionHost::new(&region, &t.descs);
    let to = RegionHost::new(&other, &t.descs);
    let mut cx = host.cx();
    // A handle cannot leave its region (§6.1(2)).
    let closed = Rc::new(RefCell::new(0));
    let handle = handle(&region, &t, &closed);
    let a = sample(&mut cx, &t);
    let v = body(&mut cx, t.tree, vec![Some(a), Some(handle)], b"");
    let live = region.stats().live();
    let e = copy_out(v.val(), &to, &[]).unwrap_err();
    assert_eq!(e, CopyError::Handle("Socket".into()));
    assert_eq!(other.stats().live(), 0);
    let heap = FrozenHeap::new(&t.descs);
    assert!(heap.freeze(v.val()).is_err());
    assert_eq!(region.stats().live(), live, "the source is as it was");
    assert_eq!(v.val().count(), 1);
}

/// A body made in the target region through a host that borrows it for a
/// shorter time can hold a value of a shorter-lived region. Kept as it is,
/// it would lead to that region's memory after its end.
#[test]
fn a_body_of_the_target_region_is_not_kept_with_a_part_that_dies_sooner() {
    let t = table();
    let outer = Region::new();
    let to = RegionHost::new(&outer, &t.descs);
    for depth in 0..3 {
        let copy = {
            let inner = Region::new();
            let mut inner_host = RegionHost::new(&inner, &t.descs);
            let mut short = RegionHost::new(&outer, &t.descs);
            let local = text(&mut inner_host.cx(), "local");
            let mut cx = short.cx();
            let own = text(&mut cx, "own");
            let mut v = body(&mut cx, t.tree, vec![Some(own), None, Some(local)], b"both");
            for _ in 0..depth {
                v = body(&mut cx, t.tree, vec![Some(v)], b"up");
            }
            let copy = copy_out(v.val(), &to, &[]).unwrap();
            assert!(!copy.val().ptr_eq(v.val()));
            let (mut a, mut b) = (copy.clone(), v.clone());
            for _ in 0..depth {
                (a, b) = (a.own_body_slot(0).unwrap(), b.own_body_slot(0).unwrap());
            }
            let part = |v: &Owned<'_>, i| v.own_body_slot(i).unwrap().val().as_ptr();
            assert_eq!(part(&a, 0), part(&b, 0), "the part there is kept");
            assert_ne!(part(&a, 2), part(&b, 2));
            assert!(outer.contains(a.own_body_slot(2).unwrap().val()));
            drop((v, b));
            assert_eq!(inner.stats().live(), 0);
            copy
        };
        // The shorter-lived region is gone.
        let mut want = r#"both["own", Null, "local"]"#.to_owned();
        for _ in 0..depth {
            want = format!("up[{want}]");
        }
        assert_eq!(show(copy.val()), want);
        assert_eq!(outer.stats().live(), depth + 3);
        drop(copy);
        assert_eq!(outer.stats().live(), 0);
    }
}

/// A resource for a handle, which counts how often it is closed.
struct Closes(Rc<RefCell<u32>>);

impl ryo_rt::handle::Resource for Closes {
    fn close(self: Box<Self>) {
        *self.0.borrow_mut() += 1;
    }
}

fn handle<'r>(region: &'r Region, t: &'r Table, closed: &Rc<RefCell<u32>>) -> Owned<'r> {
    let host = RegionHost::new(region, &t.descs);
    let closes = Box::new(Closes(closed.clone()));
    ryo_rt::handle::new_object(&host, &t.descs[t.socket], closes).unwrap()
}

#[test]
fn a_handle_behind_a_body_is_closed_once() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let closed = Rc::new(RefCell::new(0));
    let handle = handle(&region, &t, &closed);
    let v = body(&mut cx, t.tree, vec![Some(handle)], b"");
    let v = body(&mut cx, t.tree, vec![Some(v.clone()), Some(v)], b"");
    drop(v);
    assert_eq!(*closed.borrow(), 1);
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn equality_and_hash_go_through_the_owner() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let a = sample(&mut cx, &t);
    let b = sample(&mut cx, &t);
    assert!(equal(a.val(), b.val()).unwrap());
    assert_eq!(hash(a.val()), hash(b.val()), "§6.3(4)");

    // Another tag, another number of parts, and another part at any depth.
    let others = [
        body(&mut cx, t.tree, vec![], b"root"),
        body(&mut cx, t.tree, vec![None; 3], b"root"),
        {
            let x = text(&mut cx, "other");
            let leaf = body(&mut cx, t.tree, vec![Some(x)], b"leaf");
            body(
                &mut cx,
                t.tree,
                vec![a.own_body_slot(0), None, Some(leaf)],
                b"root",
            )
        },
    ];
    for o in &others {
        assert!(!equal(a.val(), o.val()).unwrap());
        assert_ne!(hash(a.val()), hash(o.val()));
    }

    // Behind a record and in a list, by the same walk.
    let mut lists = Vec::new();
    for v in [&a, &b, &others[2]] {
        let mut list = NewObj::list(&mut cx, &t.descs[t.trees], 2).unwrap();
        list.push(a.clone()).unwrap();
        list.push(v.clone()).unwrap();
        lists.push(list.finish().unwrap());
    }
    assert!(equal(lists[0].val(), lists[1].val()).unwrap());
    assert_eq!(hash(lists[0].val()), hash(lists[1].val()));
    assert!(!equal(lists[0].val(), lists[2].val()).unwrap());

    // An order is not theirs, and a reader without bodies reads none.
    let (x, y) = (Item::Obj(a.val()), Item::Obj(b.val()));
    assert_eq!(
        cmp::cmp(&OwnerBodies, x, y),
        Err(CmpError::NotOrdered { desc: t.tree })
    );
    assert_eq!(
        cmp::eq(&NoBodies, x, y),
        Err(CmpError::NoBody { desc: t.tree })
    );
}

/// A hook knows only the body of its own type: safe code that asks about
/// two types, or two tables, does not reach it.
#[test]
fn an_equality_hook_is_given_two_values_of_its_own_type() {
    let (t, second) = (table(), table());
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let tree = body(&mut cx, t.tree, vec![], b"");
    for other in [
        text(&mut cx, ""),
        body(&mut cx, t.note, vec![], b""),
        body(&mut cx, DescId::HTML, vec![], b""),
        body(
            &mut RegionHost::new(&region, &second.descs).cx(),
            second.tree,
            vec![],
            b"",
        ),
    ] {
        for (a, b) in [(&tree, &other), (&other, &tree)] {
            let mut at = MapCursor::START;
            let step = OwnerBodies.eq_step(a.val(), b.val(), &mut at);
            assert!(matches!(step, Err(CmpError::Mismatch)), "{step:?}");
            assert_eq!(OwnerBodies.eq_owned(a.val(), b.val()), None);
            assert_eq!(equal(a.val(), b.val()), Err(CmpError::Mismatch));
        }
    }
    assert_eq!(OwnerBodies.eq_owned(tree.val(), tree.val()), Some(true));
}

#[test]
fn a_nested_value_that_is_not_data_is_the_error_of_the_comparison() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let both: Vec<_> = (0..2)
        .map(|_| {
            let f = NewObj::closure(&mut cx, &t.descs[t.deferred], 0)
                .unwrap()
                .finish()
                .unwrap();
            body(&mut cx, t.tree, vec![Some(f)], b"")
        })
        .collect();
    assert!(matches!(
        equal(both[0].val(), both[1].val()),
        Err(CmpError::NotData { .. })
    ));
    assert!(matches!(hash(both[0].val()), Err(CmpError::NotData { .. })));
}

#[test]
fn a_type_compared_in_constant_time_hashes_to_a_constant() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let one = body(&mut cx, t.pin, vec![], b"1234");
    let same = body(&mut cx, t.pin, vec![], b"1234");
    let other = body(&mut cx, t.pin, vec![], b"9234");
    assert!(equal(one.val(), same.val()).unwrap());
    assert!(!equal(one.val(), other.val()).unwrap());
    // Whatever its owner's hash hook would feed (§6.9(5)).
    assert_eq!(hash(one.val()), hash(other.val()));
    // It may hand nothing nested back.
    let nested: Vec<_> = (0..2)
        .map(|_| {
            let x = text(&mut cx, "x");
            body(&mut cx, t.nested_pin, vec![Some(x)], b"")
        })
        .collect();
    assert_eq!(
        equal(nested[0].val(), nested[1].val()),
        Err(CmpError::Malformed { desc: t.nested_pin })
    );
    hash(nested[0].val()).unwrap();
}

// Writing.

/// Waits once.
async fn pause() {
    let mut waited = false;
    poll_fn(|task| {
        if waited {
            return Poll::Ready(());
        }
        waited = true;
        task.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}

fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

/// What the deferred part of a number does.
const AT_ONCE: u32 = 0;
const WAITS: u32 = 1;
const FAILS: u32 = 2;
const PANICS: u32 = 3;
const WAITS_THEN_FAILS: u32 = 4;
const PANICS_WAITING: u32 = 5;

/// A host whose function values render as `<n>`, by their number.
fn rendering<'r>(region: &'r Region, descs: &'r DescTable) -> TestHost<'r> {
    let make = move |n: u32| {
        let mut host = RegionHost::new(region, descs);
        let mut cx = host.cx();
        Value::Obj(text(&mut cx, &format!("<{n}>")))
    };
    TestHost::over(region, descs).with_call(Box::new(move |f, _| {
        let n = f.closure_function().unwrap();
        let late = || Failure::Fault(Fault::new(FaultKind::Expectation, "no such part"));
        match n {
            AT_ONCE => TestReply::Done(make(n)),
            FAILS => TestReply::Failed(late()),
            PANICS => panic!("a part that panics"),
            _ => {
                let v = make(n);
                TestReply::Waiting(Box::pin(async move {
                    pause().await;
                    match n {
                        WAITS_THEN_FAILS => Completion::Failed(late()),
                        PANICS_WAITING => panic!("while it waits"),
                        _ => Completion::Ready(v),
                    }
                }))
            }
        }
    }))
}

/// A page of the text `a"b` and the deferred parts of `numbers`.
fn page<'r>(cx: &mut NativeCx<'_, 'r>, t: &Table, numbers: &[u32]) -> Owned<'r> {
    let mut parts = vec![Some(text(cx, "a\"b"))];
    for &n in numbers {
        let descs = cx.descs();
        let f = NewObj::closure(cx, &descs[t.deferred], n).unwrap();
        parts.push(Some(f.finish().unwrap()));
    }
    body(cx, DescId::HTML, parts, b"")
}

/// Writes `v` as an encoder does, and how often it waited.
fn write<'r>(cx: &mut NativeCx<'_, 'r>, v: Owned<'r>) -> (WriteStep<'r>, usize) {
    let mut out = Output::new();
    out.push_str("[");
    let mut step = cx.write_owned(v, Format::Json, out);
    let mut waits = 0;
    while let WriteStep::Waiting(pending) = step {
        waits += 1;
        let next = block_on(pending.wait());
        step = cx.go_on(next);
    }
    (step, waits)
}

#[test]
fn a_write_waits_as_often_as_its_parts_do() {
    let t = table();
    let region = Region::new();
    {
        let mut host = rendering(&region, &t.descs);
        let mut cx = NativeCx::new(&mut host);
        for (parts, waits, want) in [
            (&[][..], 0, r#"["a\"b""#),
            (&[AT_ONCE], 0, r#"["a\"b<0>""#),
            (&[WAITS, AT_ONCE, WAITS], 2, r#"["a\"b<1><0><1>""#),
        ] {
            let v = page(&mut cx, &t, parts);
            let kept = v.clone();
            let (step, waited) = write(&mut cx, v);
            let WriteStep::Done(out) = step else {
                panic!("{step:?}")
            };
            assert_eq!(core::str::from_utf8(out.as_bytes()), Ok(want));
            assert_eq!(waited, waits);
            assert_eq!(kept.val().count(), 1, "the write gave its count back");
        }
    }
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn a_write_that_fails_gives_the_value_back() {
    let t = table();
    let region = Region::new();
    {
        let mut host = rendering(&region, &t.descs);
        let mut cx = NativeCx::new(&mut host);
        for (last, kind) in [
            (FAILS, FaultKind::Expectation),
            (PANICS, FaultKind::Internal),
            (WAITS_THEN_FAILS, FaultKind::Expectation),
            (PANICS_WAITING, FaultKind::Internal),
        ] {
            let v = page(&mut cx, &t, &[WAITS, last, AT_ONCE]);
            let kept = v.clone();
            let (step, _) = write(&mut cx, v);
            assert!(
                matches!(&step, WriteStep::Failed(Failure::Fault(f)) if f.kind == kind),
                "{step:?}"
            );
            assert_eq!(kept.val().count(), 1);
            assert!(cx.channel().is_empty());
        }
    }
    assert_eq!(region.stats().live(), 0);
}

/// `Note("root", ["a\"b", null, Note("leaf", ["deep"])])`.
fn note<'r>(cx: &mut NativeCx<'_, 'r>, t: &Table) -> Owned<'r> {
    let deep = text(cx, "deep");
    let leaf = body(cx, t.note, vec![Some(deep)], b"leaf");
    let a = text(cx, "a\"b");
    body(cx, t.note, vec![Some(a), None, Some(leaf)], b"root")
}

#[test]
fn one_type_goes_through_every_hook() {
    const WRITTEN: &str = r#"[["root","a\"b",null,["leaf","deep"]]"#;
    let t = table();
    let heap = FrozenHeap::new(&t.descs);
    let (region, other) = (Region::new(), Region::new());
    {
        let mut host = RegionHost::new(&region, &t.descs);
        let to = RegionHost::new(&other, &t.descs);
        let mut cx = host.cx();
        let v = note(&mut cx, &t);
        let copied = copy_out(v.val(), &to, &[]).unwrap();
        let frozen = heap.freeze(v.val()).unwrap();
        let own = make_unique(&mut cx, v.clone()).unwrap().into_owned();
        assert!(!own.val().ptr_eq(v.val()));
        assert_eq!((region.stats().live(), other.stats().live()), (5, 4));
        assert_eq!(heap.objects(), 4);

        let leaf = v.own_body_slot(2).unwrap();
        for same in [copied.val(), frozen.val(), own.val()] {
            assert_eq!(show(same), show(v.val()));
            assert!(equal(v.val(), same).unwrap());
            assert_eq!(hash(v.val()), hash(same), "§6.3(4)");
            assert!(!equal(leaf.val(), same).unwrap());
            assert_ne!(hash(leaf.val()), hash(same));
        }
        for v in [v.clone(), copied.clone(), frozen.owned(), own.clone()] {
            let (WriteStep::Done(out), 0) = write(&mut cx, v) else {
                panic!("it is written without a wait")
            };
            assert_eq!(core::str::from_utf8(out.as_bytes()), Ok(WRITTEN));
        }
        for v in [&v, &copied, &own] {
            assert_eq!(v.val().count(), 1);
        }
    }
    assert_eq!((region.stats().live(), other.stats().live()), (0, 0));
}

#[test]
fn a_write_hook_that_panics_gives_the_value_back() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    for (tag, waits) in [(PANICS_AT_ONCE, 0), (PANICS_LATER, 1)] {
        let part = text(&mut cx, "part");
        let v = body(&mut cx, t.note, vec![Some(part)], tag);
        let (step, waited) = write(&mut cx, v.clone());
        assert!(
            matches!(&step, WriteStep::Failed(Failure::Fault(f)) if f.kind == FaultKind::Internal),
            "{step:?}"
        );
        assert_eq!(waited, waits);
        assert_eq!(v.val().count(), 1);
        assert!(cx.channel().is_empty());
    }
    // The context is fit for the next write.
    let v = note(&mut cx, &t);
    assert!(matches!(write(&mut cx, v), (WriteStep::Done(_), 0)));
    assert_eq!(region.stats().live(), 0);
}

/// A resource whose `close` panics, after it has counted.
struct Slams(Rc<RefCell<u32>>);

impl ryo_rt::handle::Resource for Slams {
    fn close(self: Box<Self>) {
        *self.0.borrow_mut() += 1;
        panic!("a close that panics");
    }
}

/// Neither a failure nor a future left by a hook is seen by who asked for
/// the write, and whatever a write gives up is given up within it: also the
/// last count of a handle whose `close` panics.
#[test]
fn a_write_leaves_nothing_in_a_context_and_no_panic_leaves_a_write() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let closed = Rc::new(RefCell::new(0));
    let mut closes = 0;
    for slams in [false, true] {
        for (id, tag, kind) in [
            (t.note, LEAVES_A_FAILURE, FaultKind::Internal),
            (t.note, LEAVES_A_FUTURE, FaultKind::Internal),
            (t.note, LEAVES_AND_FAILS, FaultKind::Expectation),
            (t.note, LEAVES_AND_PANICS, FaultKind::Internal),
            // Without a hook for it.
            (t.tree, b"no form", FaultKind::Internal),
        ] {
            let resource: Box<dyn ryo_rt::handle::Resource> = if slams {
                Box::new(Slams(closed.clone()))
            } else {
                Box::new(Closes(closed.clone()))
            };
            let on = RegionHost::new(&region, &t.descs);
            let handle = ryo_rt::handle::new_object(&on, &t.descs[t.socket], resource).unwrap();
            let v = body(&mut cx, id, vec![Some(handle)], tag);
            let step = cx.write_owned(v, Format::Json, Output::new());
            closes += 1;
            let tag = String::from_utf8_lossy(tag);
            assert_eq!(*closed.borrow(), closes, "{tag}: closed by now");
            assert!(cx.channel().is_empty(), "{tag}");
            assert_eq!(region.stats().live(), 0, "{tag}");
            match step {
                WriteStep::NoForm(_) => assert!(id == t.tree && !slams),
                WriteStep::Failed(Failure::Fault(f)) => assert_eq!(f.kind, kind, "{tag}"),
                other => panic!("{tag}: {other:?}"),
            }
        }
    }
}

#[test]
fn a_write_dropped_while_it_waits_gives_the_value_back() {
    let t = table();
    let region = Region::new();
    {
        let mut host = rendering(&region, &t.descs);
        let mut cx = NativeCx::new(&mut host);
        let v = page(&mut cx, &t, &[WAITS, WAITS]);
        let kept = v.clone();
        // Before it is awaited, while it is, and between its two waits.
        drop(cx.write_owned(v.clone(), Format::Json, Output::new()));
        assert_eq!(kept.val().count(), 2);
        let WriteStep::Waiting(pending) = cx.write_owned(v.clone(), Format::Json, Output::new())
        else {
            panic!("it waits")
        };
        {
            let mut f = pin!(pending.wait());
            let mut task = Context::from_waker(Waker::noop());
            assert!(f.as_mut().poll(&mut task).is_pending());
        }
        assert_eq!(kept.val().count(), 2);
        let WriteStep::Waiting(pending) = cx.write_owned(v, Format::Json, Output::new()) else {
            panic!("it waits")
        };
        let next = block_on(pending.wait());
        assert_eq!(kept.val().count(), 2);
        drop(next);
        assert_eq!(kept.val().count(), 1);
    }
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn a_value_without_a_form_hands_the_output_back() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    // No hooks, hooks without a write, and a format the owner has not.
    let s = text(&mut cx, "s");
    let tree = sample(&mut cx, &t);
    let html = page(&mut cx, &t, &[]);
    for (v, format) in [
        (s, Format::Json),
        (tree, Format::Json),
        (html, Format::Column),
    ] {
        let step = cx.write_owned(v, format, Output::from(b"kept".to_vec()));
        let WriteStep::NoForm(out) = step else {
            panic!("{step:?}")
        };
        assert_eq!(out.into_bytes(), b"kept");
    }
    assert_eq!(region.stats().live(), 0);
}

// Which descriptors take hooks.

fn no_entry<'v>(_: Val<'v>, _: &mut MapCursor) -> Option<(Item<'v>, Item<'v>)> {
    None
}

static PLAIN: OwnerHooks = OwnerHooks::slots();
static EQUALITY: OwnerHooks = OwnerHooks::slots().with_equality(tree_equal, tree_hash);
static ENTRIES: OwnerHooks = OwnerHooks::slots().with_entries(no_entry);

#[test]
fn hooks_are_refused_where_nothing_would_use_them() {
    let refused = |id: fn(&Ids) -> DescId, hooks| {
        let (mut b, t) = builder();
        let id = id(&t);
        b.set_hooks(id, hooks).unwrap();
        match b.build() {
            Err(DescError::HooksNotAllowed { id: at, why }) if at == id => Some(why),
            Ok(_) => None,
            Err(e) => panic!("{e}"),
        }
    };
    use HooksRefused::{Form, Handle, NotOwned, Unused};
    assert_eq!(refused(|t| t.holder, &PLAIN), Some(NotOwned));
    assert_eq!(refused(|t| t.trees, &PLAIN), Some(NotOwned));
    assert_eq!(refused(|t| t.deferred, &PLAIN), Some(NotOwned));
    assert_eq!(refused(|_| DescId::INT, &PLAIN), Some(NotOwned));
    assert_eq!(refused(|_| DescId::ERROR, &PLAIN), Some(NotOwned));
    assert_eq!(refused(|t| t.socket, &PLAIN), Some(Handle));
    assert_eq!(refused(|_| DescId::STR, &PLAIN), Some(Form));
    assert_eq!(refused(|t| t.bare, &ENTRIES), Some(Unused));
    for id in [DescId::JSON, DescId::HTML] {
        let (mut b, _) = builder();
        b.set_hooks(id, &EQUALITY).unwrap();
        assert!(b.build().is_ok());
    }
    assert_eq!(refused(|t| t.bare, &EQUALITY), None);

    let (mut b, _) = builder();
    let unknown = DescId(9_999);
    assert_eq!(
        b.set_hooks(unknown, &PLAIN),
        Err(DescError::Unknown { id: unknown })
    );
}

#[test]
fn hooks_are_no_part_of_what_a_descriptor_is() {
    let with = table();
    let (b, t) = builder();
    let without = b.build().unwrap();
    assert_eq!(&with.descs[with.tree], &without[t.tree]);
    assert!(with.descs[with.tree].hooks().is_some());
    assert!(without[t.tree].hooks().is_none());

    // Without them a value is as it was before there were any: not copied,
    // not compared.
    let (region, other) = (Region::new(), Region::new());
    let mut host = RegionHost::new(&region, &with.descs);
    let to = RegionHost::new(&other, &with.descs);
    let mut cx = host.cx();
    let desc = &with.descs[with.bare];
    let v = ryo_rt::cmp::testing::owner_object(&mut cx, desc).unwrap();
    assert!(matches!(
        copy_out(v.val(), &to, &[]),
        Err(CopyError::Owner(_))
    ));
    let shared = v.clone();
    assert!(make_unique(&mut cx, shared).is_err());
    let w = ryo_rt::cmp::testing::owner_object(&mut cx, desc).unwrap();
    assert_eq!(
        equal(v.val(), w.val()),
        Err(CmpError::NoBody { desc: with.bare })
    );
    // An object with an empty body is none of a type with hooks.
    let hooked = &with.descs[with.tree];
    assert!(ryo_rt::cmp::testing::owner_object(&mut cx, hooked).is_err());
}
