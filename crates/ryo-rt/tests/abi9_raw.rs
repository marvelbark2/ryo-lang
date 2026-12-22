//! Bodies of the raw form, whose owner says how large a block is and where
//! its next reference lies: an opaque type, a map, and a string of the form
//! that [`BYTES_FLAG`] marks. Each is released, copied, frozen, changed
//! after a copy, compared, hashed and written as any other value's, and a
//! hook that panics costs no more than its own object.
//!
//! No test reads a flagged string through [`Val`]: its readers do not know
//! the form yet.

#![warn(clippy::undocumented_unsafe_blocks)]

use core::cell::Cell;
use core::future::{Future, poll_fn};
use core::hash::Hasher;
use core::mem::ManuallyDrop;
use core::pin::pin;
use core::ptr::NonNull;
use core::task::{Context, Poll, Waker};
use std::collections::{HashMap, HashSet};
use std::hash::DefaultHasher;
use std::panic::{AssertUnwindSafe, catch_unwind};

use ryo_rt::abi::testing::{TestHost, TestReply};
use ryo_rt::abi::{
    CallArg, Called, Completion, Failure, Fault, FaultKind, Item, NativeCx, NewObj, Output, Owned,
    Val, Value, WriteError, WriteNext, WriteStep,
};
use ryo_rt::cmp::{self, CmpError, EqStep, HashStep, MapCursor};
use ryo_rt::desc::{
    DescBuilder, DescError, DescId, DescTable, FieldDecl, Format, HooksRefused, Kind, OpaqueClass,
    OwnerBodies, OwnerHooks, Ret, TyRef,
};
use ryo_rt::handle::{Resource, new_object};
use ryo_rt::layout::{BYTES_FLAG, ObjHeader};
use ryo_rt::rc::{CopyError, copy_out, make_unique};
use ryo_rt::region::{FrozenHeap, Region, RegionHost};

const DEEP: usize = if cfg!(miri) { 2_000 } else { 200_000 };

// The body of all three: at 16 the number of slots, at 20 a tag, then the
// slots.

const SLOTS_AT: usize = 24;

thread_local! {
    /// The calls of a hook left until one panics.
    static CALLS_LEFT: Cell<Option<usize>> = const { Cell::new(None) };
    /// The object whose hook panicked last, and the offset from which it was
    /// asked for a slot; past every slot where it was asked for its size.
    static PANICKED: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

/// Whether the hook call for `obj`, which asks for its slots from `from` on,
/// is the one to panic.
fn called(obj: NonNull<ObjHeader>, from: usize) {
    CALLS_LEFT.with(|c| {
        if let Some(n) = c.get() {
            c.set(n.checked_sub(1));
            if n == 0 {
                PANICKED.set(Some((obj.addr().get(), from)));
                panic!("a hook that panics");
            }
        }
    });
}

/// Runs `f` with the hook call number `n`, from 0, panicking. Whether one
/// did, and what `f` yielded if not.
fn panics_at<T>(n: usize, f: impl FnOnce() -> T) -> Option<T> {
    CALLS_LEFT.with(|c| c.set(Some(n)));
    let r = catch_unwind(AssertUnwindSafe(f));
    CALLS_LEFT.with(|c| c.set(None));
    r.ok()
}

/// # Safety
///
/// `obj` is an object with the body of these tests.
unsafe fn word(obj: NonNull<ObjHeader>, at: usize) -> u32 {
    // SAFETY: the body has 4-aligned words at 16 and 20.
    unsafe { obj.as_ptr().cast::<u8>().add(at).cast::<u32>().read() }
}

/// # Safety
///
/// As [`word`].
unsafe fn size(obj: NonNull<ObjHeader>) -> usize {
    called(obj, usize::MAX);
    // SAFETY: the caller's obligation.
    SLOTS_AT + 8 * unsafe { word(obj, 16) } as usize
}

/// # Safety
///
/// As [`word`], and `i` is below the number of slots.
unsafe fn slot(obj: NonNull<ObjHeader>, i: usize) -> *mut ObjHeader {
    // SAFETY: slot `i` lies inside the block.
    unsafe {
        obj.as_ptr()
            .cast::<u8>()
            .add(SLOTS_AT + 8 * i)
            .cast::<*mut ObjHeader>()
            .read()
    }
}

/// Leaves out the slots that hold null.
///
/// # Safety
///
/// As [`word`].
unsafe fn next_ref(obj: NonNull<ObjHeader>, from: usize) -> Option<usize> {
    called(obj, from);
    // SAFETY: the caller's obligation.
    let slots = unsafe { word(obj, 16) } as usize;
    (from.saturating_sub(SLOTS_AT).div_ceil(8)..slots)
        // SAFETY: `i` is below the number of slots.
        .find(|&i| !unsafe { slot(obj, i) }.is_null())
        .map(|i| SLOTS_AT + 8 * i)
}

/// Slot `i` of `v`, an object with the body of these tests.
fn part<'v>(v: Val<'v>, i: usize) -> Option<Item<'v>> {
    // SAFETY: these tests ask only about objects they made with this body.
    let p = unsafe {
        if i >= word(v.as_ptr(), 16) as usize {
            return None;
        }
        slot(v.as_ptr(), i)
    };
    Some(NonNull::new(p).map_or(Item::Null, |p| {
        // SAFETY: a live object for as long as `v`, which holds a count.
        Item::Obj(unsafe { Val::from_raw(p) })
    }))
}

fn tag(v: Val<'_>) -> u32 {
    // SAFETY: as in `part`.
    unsafe { word(v.as_ptr(), 20) }
}

fn equal_step<'v>(a: Val<'v>, b: Val<'v>, at: &mut MapCursor) -> Result<EqStep<'v>, CmpError> {
    let i = at.state[0] as usize;
    at.state[0] += 1;
    Ok(match (part(a, i), part(b, i)) {
        _ if tag(a) != tag(b) => EqStep::Differ,
        (Some(x), Some(y)) => EqStep::Nested(x, y),
        (None, None) => EqStep::Equal,
        _ => EqStep::Differ,
    })
}

fn hash_step<'v>(
    a: Val<'v>,
    at: &mut MapCursor,
    h: &mut dyn Hasher,
) -> Result<HashStep<'v>, CmpError> {
    let i = at.state[0] as usize;
    at.state[0] += 1;
    if i == 0 {
        h.write_u32(tag(a));
    }
    Ok(part(a, i).map_or(HashStep::Done, HashStep::Nested))
}

/// The entry at the cursor's rank. Anyone can make up a cursor: one past
/// the entries has none.
fn next_entry<'v>(map: Val<'v>, at: &mut MapCursor) -> Option<(Item<'v>, Item<'v>)> {
    let i = usize::try_from(at.state[0]).ok()?;
    let entry = (part(map, i.checked_mul(2)?)?, part(map, i * 2 + 1)?);
    at.state[0] += 1;
    Some(entry)
}

/// The tag, then what each part comes to: a text itself, `null`, or what a
/// function value yields, called in its turn.
fn write_ring<'r>(
    cx: &mut NativeCx<'_, 'r>,
    v: Owned<'r>,
    format: Format,
    mut out: Output,
) -> WriteStep<'r> {
    if format != Format::Json {
        return WriteStep::NoForm(out);
    }
    out.push_str(&tag(v.val()).to_string());
    write_parts(cx, v, 0, out)
}

fn write_parts<'r>(
    cx: &mut NativeCx<'_, 'r>,
    v: Owned<'r>,
    first: usize,
    mut out: Output,
) -> WriteStep<'r> {
    for i in first.. {
        let Some(p) = part(v.val(), i) else { break };
        let Item::Obj(p) = p else {
            out.push_str(",null");
            continue;
        };
        if let Some(text) = p.str() {
            out.push_str(&format!(",{text}"));
            continue;
        }
        // SAFETY: the slot's count, only lent: it is never dropped here, and
        // the clone is a count of its own. What an object of 'r refers to
        // lives for 'r.
        let f = ManuallyDrop::new(unsafe { Owned::from_raw(p.as_ptr()) });
        let f = Owned::clone(&f);
        match cx.call_fn(CallArg::owned(&f), &[]) {
            Ok(Called::Done(Value::Obj(o))) => {
                out.push_str(&format!(",{}", o.val().str().unwrap()));
            }
            Ok(Called::Failed(f)) => return WriteStep::Failed(f),
            Ok(Called::Waiting(call)) => {
                return WriteStep::wait(async move {
                    let resumed = call.wait().await;
                    WriteNext::new(move |cx| match cx.resume(resumed) {
                        Called::Done(Value::Obj(o)) => {
                            out.push_str(&format!(",{}", o.val().str().unwrap()));
                            write_parts(cx, v, i + 1, out)
                        }
                        Called::Failed(f) => WriteStep::Failed(f),
                        other => panic!("{other:?}"),
                    })
                });
            }
            other => panic!("{other:?}"),
        }
    }
    WriteStep::Done(out)
}

// SAFETY: every object of these descriptors (for `str`, every one with the
// flag set) is made by `raw`, which allocates 24 bytes and 8 for each slot,
// writes their number at 16, and stores a count or null in each slot; a
// copy of it has the same bytes. The hooks read the object's own block only,
// answer the slots in ascending order, and leave out those that hold null.
const RAW: OwnerHooks = unsafe { OwnerHooks::raw(size, next_ref) };
static RING: OwnerHooks = RAW
    .with_equality(equal_step, hash_step)
    .with_write(write_ring);
static MAP: OwnerHooks = RAW.with_entries(next_entry);
static ROPE: OwnerHooks = RAW;

struct Table {
    descs: DescTable,
    ring: DescId,
    map: DescId,
    socket: DescId,
    strs: DescId,
    holder: DescId,
    deferred: DescId,
}

fn table() -> Table {
    let mut b = DescBuilder::new();
    let class = |class| Kind::Opaque { class };
    let ring = b.add(
        "Ring",
        class(OpaqueClass::Data {
            encodable: true,
            constant_time: false,
        }),
    );
    let socket = b.add("Socket", class(OpaqueClass::Handle));
    let str_ = TyRef::of(DescId::STR);
    let map = b.add(
        "map<str, Ring>",
        Kind::Map {
            key: str_,
            value: TyRef::of(ring),
        },
    );
    let strs = b.add("[str]", Kind::List { elem: str_ });
    let holder = b.add(
        "Holder",
        Kind::Record {
            fields: [
                FieldDecl::new("name", str_),
                FieldDecl::new("map", TyRef::nullable(map)),
                FieldDecl::new("socket", TyRef::nullable(socket)),
            ]
            .into(),
            row_of: None,
        },
    );
    let f = b.add(
        "() -> str",
        Kind::Function {
            params: [].into(),
            result: Ret::Value(str_),
        },
    );
    let deferred = b.add(
        "a deferred part",
        Kind::Closure {
            function: f,
            captures: [].into(),
        },
    );
    b.set_hooks(ring, &RING).unwrap();
    b.set_hooks(map, &MAP).unwrap();
    b.set_hooks(DescId::STR, &ROPE).unwrap();
    Table {
        descs: b.build().unwrap(),
        ring,
        map,
        socket,
        strs,
        holder,
        deferred,
    }
}

fn raw<'r>(
    cx: &mut NativeCx<'_, 'r>,
    id: DescId,
    aux: u32,
    tag: u32,
    slots: Vec<Option<Owned<'r>>>,
) -> Owned<'r> {
    let descs = cx.descs();
    let p = cx.alloc(&descs[id], SLOTS_AT + 8 * slots.len());
    let at = p.as_ptr().cast::<u8>();
    // SAFETY: the block is fresh, 8-aligned, and as large as the header, two
    // words and the slots; each slot gets a count or null, and the one count
    // of the object goes to the caller.
    unsafe {
        p.as_ptr().write(ObjHeader::new(&descs[id], aux));
        at.add(16).cast::<u32>().write(slots.len() as u32);
        at.add(20).cast::<u32>().write(tag);
        for (i, v) in slots.into_iter().enumerate() {
            let v = v.map_or(core::ptr::null_mut(), |v| v.into_raw().as_ptr());
            at.add(SLOTS_AT + 8 * i).cast::<*mut ObjHeader>().write(v);
        }
        Owned::from_raw(p)
    }
}

fn text<'r>(cx: &mut NativeCx<'_, 'r>, s: &str) -> Owned<'r> {
    let descs = cx.descs();
    NewObj::byte_string(cx, &descs[DescId::STR], s.as_bytes()).unwrap()
}

/// A string of the second form, made of pieces.
fn rope<'r>(cx: &mut NativeCx<'_, 'r>, pieces: &[&str]) -> Owned<'r> {
    let len: usize = pieces.iter().map(|p| p.len()).sum();
    let pieces = pieces.iter().map(|p| Some(text(cx, p))).collect();
    raw(cx, DescId::STR, BYTES_FLAG | len as u32, 0, pieces)
}

fn map<'r>(cx: &mut NativeCx<'_, 'r>, t: &Table, entries: Vec<(&str, Owned<'r>)>) -> Owned<'r> {
    let n = entries.len() as u32;
    let slots = entries
        .into_iter()
        .flat_map(|(k, v)| [Some(text(cx, k)), Some(v)])
        .collect();
    raw(cx, t.map, n, 0, slots)
}

/// Seven objects: a ring of a text, null, and a ring of a rope of two and a
/// text shared with the first.
fn sample<'r>(cx: &mut NativeCx<'_, 'r>, t: &Table) -> Owned<'r> {
    let shared = text(cx, "shared");
    let rope = rope(cx, &["left", "right"]);
    let inner = raw(cx, t.ring, 0, 7, vec![Some(rope), Some(shared.clone())]);
    let other = text(cx, "other");
    raw(
        cx,
        t.ring,
        0,
        1,
        vec![Some(shared), None, Some(inner), Some(other)],
    )
}

const SAMPLE: &str = r#"1["shared", null, 7[0["left", "right"], "shared"], "other"]"#;
const SAMPLE_OBJECTS: u64 = 7;

/// Never asks a flagged string for its text.
fn show(v: Val<'_>) -> String {
    if v.desc().id() == DescId::STR && v.aux() & BYTES_FLAG == 0 {
        return format!("{:?}", v.str().unwrap());
    }
    let parts: Vec<String> = (0..)
        .map_while(|i| part(v, i))
        .map(|p| p.as_obj().map_or("null".to_owned(), show))
        .collect();
    format!("{}[{}]", tag(v), parts.join(", "))
}

fn hash(v: Val<'_>) -> u64 {
    let mut h = DefaultHasher::new();
    cmp::hash(&OwnerBodies, Item::Obj(v), &mut h).unwrap();
    h.finish()
}

fn equal(a: Val<'_>, b: Val<'_>) -> bool {
    cmp::eq(&OwnerBodies, Item::Obj(a), Item::Obj(b)).unwrap()
}

struct Quiet;

impl Resource for Quiet {
    fn close(self: Box<Self>) {}
}

#[test]
fn a_raw_body_is_released_with_all_it_holds() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let v = sample(&mut cx, &t);
    assert_eq!(show(v.val()), SAMPLE);
    assert_eq!(region.stats().live(), SAMPLE_OBJECTS);
    let kept = v.clone();
    drop(v);
    assert_eq!(region.stats().live(), SAMPLE_OBJECTS);
    drop(kept);
    assert_eq!(region.stats().live(), 0);
    // The block goes back under the size it was allocated with: the next
    // object of that size takes it.
    let a = raw(&mut cx, t.ring, 0, 0, vec![None, None, None]);
    let at = a.val().as_ptr();
    drop(a);
    let b = raw(&mut cx, t.ring, 0, 0, vec![None, None, None]);
    assert_eq!(b.val().as_ptr(), at);
}

#[test]
fn a_very_long_chain_costs_no_native_stack() {
    let t = table();
    let (region, other) = (Region::new(), Region::new());
    let mut host = RegionHost::new(&region, &t.descs);
    let to = RegionHost::new(&other, &t.descs);
    let mut cx = host.cx();
    let chains = ["end", "end", "END"].map(|end| {
        let mut v = text(&mut cx, end);
        for _ in 0..DEEP {
            v = raw(&mut cx, t.ring, 0, 0, vec![None, Some(v)]);
        }
        v
    });
    let [a, b, c] = &chains;
    let copy = copy_out(a.val(), &to, &[]).unwrap();
    let heap = FrozenHeap::new(&t.descs);
    let frozen = heap.freeze(a.val()).unwrap();
    assert!(equal(a.val(), b.val()) && equal(copy.val(), frozen.val()));
    assert!(!equal(a.val(), c.val()));
    assert_eq!(hash(a.val()), hash(b.val()));
    drop(copy);
    drop(chains);
    assert_eq!((region.stats().live(), other.stats().live()), (0, 0));

    // A chain of flagged strings, which say of themselves that they hold
    // nothing.
    let mut v = text(&mut cx, "end");
    for _ in 0..DEEP {
        v = raw(&mut cx, DescId::STR, BYTES_FLAG | 3, 0, vec![Some(v)]);
    }
    let copy = copy_out(v.val(), &to, &[]).unwrap();
    drop((v, copy));
    assert_eq!((region.stats().live(), other.stats().live()), (0, 0));
}

#[test]
fn a_shared_raw_body_is_copied_before_it_changes() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    for flagged in [false, true] {
        let v = if flagged {
            rope(&mut cx, &["a", "b"])
        } else {
            sample(&mut cx, &t)
        };
        let kept = v.clone();
        let live = region.stats().live();
        let own = make_unique(&mut cx, v).unwrap();
        assert_eq!(region.stats().live(), live + 1, "one level is copied");
        assert_eq!((own.val().count(), kept.val().count()), (1, 1));
        assert_eq!(own.val().aux(), kept.val().aux());
        assert_eq!(show(own.val()), show(kept.val()));
        let first = part(kept.val(), 0).unwrap().as_obj().unwrap();
        assert!(first.count() >= 2, "held by the value and by its copy");
        drop(kept);
        drop(own);
        assert_eq!(region.stats().live(), 0);
    }
}

#[test]
fn a_raw_body_is_copied_out_and_frozen_with_its_sharing() {
    let t = table();
    let (region, other) = (Region::new(), Region::new());
    let mut host = RegionHost::new(&region, &t.descs);
    let to = RegionHost::new(&other, &t.descs);
    let mut cx = host.cx();
    let v = sample(&mut cx, &t);
    let copy = copy_out(v.val(), &to, &[]).unwrap();
    assert_eq!(show(copy.val()), SAMPLE);
    assert_eq!(other.stats().live(), SAMPLE_OBJECTS);
    assert!(equal(v.val(), v.val()));

    // One already there is kept.
    let kept = copy_out(copy.val(), &to, &[]).unwrap();
    assert!(kept.val().ptr_eq(copy.val()));
    drop(kept);

    let heap = FrozenHeap::new(&t.descs);
    let shared = heap.freeze(v.val()).unwrap();
    assert_eq!(heap.objects(), SAMPLE_OBJECTS);
    std::thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| {
                assert_eq!(show(shared.val()), SAMPLE);
                let region = Region::new();
                let mut host = RegionHost::new(&region, &t.descs);
                let mut cx = host.cx();
                let holds = raw(&mut cx, t.ring, 0, 0, vec![Some(shared.owned())]);
                // Its frozen part is kept, not copied.
                let own = make_unique(&mut cx, holds.clone()).unwrap();
                assert_eq!(region.stats().live(), 2);
                drop((holds, own));
                assert_eq!(region.stats().live(), 0);
            });
        }
    });
    drop((v, copy));
    assert_eq!((region.stats().live(), other.stats().live()), (0, 0));
}

#[test]
fn a_part_kept_in_the_target_gives_its_holder_a_copy_around_it() {
    let t = table();
    let outer = Region::new();
    let mut outer_host = RegionHost::new(&outer, &t.descs);
    let to = RegionHost::new(&outer, &t.descs);
    let mut ocx = outer_host.cx();
    let already = text(&mut ocx, "already here");
    let inner = Region::new();
    let mut host = RegionHost::new(&inner, &t.descs);
    let mut cx = host.cx();
    // Slots before the one that needs a copy are kept, with a count each.
    let new = text(&mut cx, "new");
    let v = raw(
        &mut cx,
        t.ring,
        0,
        3,
        vec![
            Some(already.clone()),
            None,
            Some(already.clone()),
            Some(new),
        ],
    );
    let copy = copy_out(v.val(), &to, &[]).unwrap();
    assert_eq!(already.val().count(), 5);
    let first = part(copy.val(), 0).unwrap().as_obj().unwrap();
    assert!(first.ptr_eq(already.val()));
    drop(v);
    drop(copy);
    assert_eq!(already.val().count(), 1);
    drop(already);
    assert_eq!((inner.stats().live(), outer.stats().live()), (0, 0));
}

/// Every object that `v` reaches through the bodies of these tests, itself
/// first.
fn reached<'v>(v: Val<'v>) -> Vec<Val<'v>> {
    let mut all = vec![v];
    if v.desc().id() != DescId::STR || v.aux() & BYTES_FLAG != 0 {
        for p in (0..).map_while(|i| part(v, i)).filter_map(|p| p.as_obj()) {
            all.extend(reached(p));
        }
    }
    all
}

/// A host over the target region that borrows it for a shorter time makes
/// objects there that hold values of a shorter-lived region. Kept as they
/// are, they would lead to that region's memory after its end.
#[test]
fn a_body_of_the_target_region_is_not_kept_with_a_part_that_dies_sooner() {
    let t = table();
    let outer = Region::new();
    let to = RegionHost::new(&outer, &t.descs);
    for flagged in [false, true] {
        for depth in 0..3 {
            let (copy, own_at) = {
                let inner = Region::new();
                let mut inner_host = RegionHost::new(&inner, &t.descs);
                let mut short = RegionHost::new(&outer, &t.descs);
                let local = text(&mut inner_host.cx(), "local");
                let mut cx = short.cx();
                let own = text(&mut cx, "own");
                let own_at = own.val().as_ptr();
                let parts = vec![Some(own), None, Some(local)];
                let mut v = if flagged {
                    raw(&mut cx, DescId::STR, BYTES_FLAG | 8, 9, parts)
                } else {
                    raw(&mut cx, t.ring, 0, 9, parts)
                };
                for _ in 0..depth {
                    v = raw(&mut cx, t.ring, 0, 1, vec![Some(v)]);
                }
                let in_outer = |v: &Val<'_>| outer.contains(*v);
                assert_eq!(reached(v.val()).iter().filter(|v| !in_outer(v)).count(), 1);

                let copy = copy_out(v.val(), &to, &[]).unwrap();
                assert!(!copy.val().ptr_eq(v.val()));
                assert!(reached(copy.val()).iter().all(in_outer));
                drop(v);
                assert_eq!(inner.stats().live(), 0);
                (copy, own_at)
            };
            // The shorter-lived region is gone.
            let mut want = r#"9["own", null, "local"]"#.to_owned();
            for _ in 0..depth {
                want = format!("1[{want}]");
            }
            assert_eq!(show(copy.val()), want);
            let all = reached(copy.val());
            assert_eq!(all.len(), depth + 3);
            assert_eq!(all[depth + 1].as_ptr(), own_at, "the part there is kept");
            assert_eq!(all[depth + 1].count(), 1);
            drop(copy);
            assert_eq!(outer.stats().live(), 0);
        }
    }
}

#[test]
fn a_flagged_string_is_released_and_copied_inside_other_values() {
    let t = table();
    let (region, other) = (Region::new(), Region::new());
    let mut host = RegionHost::new(&region, &t.descs);
    let to = RegionHost::new(&other, &t.descs);
    let mut cx = host.cx();

    let mut list = NewObj::list(&mut cx, &t.descs[t.strs], 3).unwrap();
    for _ in 0..2 {
        let r = rope(&mut cx, &["a", "b", "c"]);
        list.push(r).unwrap();
    }
    let plain = text(&mut cx, "plain");
    list.push(plain).unwrap();
    let list = list.finish().unwrap();
    let mut holder = NewObj::fields(&mut cx, &t.descs[t.holder]).unwrap();
    let r = rope(&mut cx, &["x", "y"]);
    holder.set(0, r).unwrap();
    let holder = holder.finish().unwrap();
    assert_eq!(region.stats().live(), (1 + 2 * 4 + 1) + (1 + 3));

    for v in [&list, &holder] {
        let live = region.stats().live();
        let own = make_unique(&mut cx, v.clone()).unwrap();
        assert_eq!(region.stats().live(), live + 1);
        drop(own);
        assert_eq!(region.stats().live(), live);

        let copy = copy_out(v.val(), &to, &[]).unwrap();
        let first = if v.val().ptr_eq(list.val()) {
            copy.own_elem(0)
        } else {
            copy.own_field(0)
        };
        assert!(show(first.unwrap().val()).starts_with("0["));
        drop(copy);
        assert_eq!(other.stats().live(), 0);
        FrozenHeap::new(&t.descs).freeze(v.val()).unwrap();
    }
    drop((list, holder));
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn a_failed_copy_gives_back_flagged_strings_and_raw_bodies() {
    let t = table();
    let (region, other) = (Region::new(), Region::new());
    let mut host = RegionHost::new(&region, &t.descs);
    let to = RegionHost::new(&other, &t.descs);
    let handles = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let mut holder = NewObj::fields(&mut cx, &t.descs[t.holder]).unwrap();
    let r = rope(&mut cx, &["x", "y"]);
    holder.set(0, r).unwrap();
    let ring = sample(&mut cx, &t);
    let entries = vec![("k", ring)];
    let m = map(&mut cx, &t, entries);
    holder.set(1, m).unwrap();
    let handle = new_object(&handles, &t.descs[t.socket], Box::new(Quiet)).unwrap();
    holder.set(2, handle).unwrap();
    let holder = holder.finish().unwrap();
    let live = region.stats().live();
    assert_eq!(
        copy_out(holder.val(), &to, &[]).unwrap_err(),
        CopyError::Handle("Socket".into())
    );
    assert_eq!(other.stats().live(), 0);
    assert_eq!(region.stats().live(), live);
    drop(holder);
    assert_eq!(region.stats().live(), 0);
}

/// A copy that fails gives back its levels one by one, and a hook that panics
/// at one of them does not keep the others.
#[test]
fn a_hook_that_panics_while_a_failed_copy_is_given_back_costs_its_own_object_only() {
    let (t, foreign) = (table(), table());
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut foreign_host = RegionHost::new(&region, &foreign.descs);
    let mut cx = host.cx();
    // Four levels, each a text and the next; the last holds a value of
    // another table, which cannot be copied.
    let mut v = text(&mut foreign_host.cx(), "foreign");
    for _ in 0..4 {
        let first = text(&mut cx, "built");
        v = raw(&mut cx, t.ring, 0, 0, vec![Some(first), Some(v)]);
    }
    let mut source = HashMap::new();
    graph(v.val(), &mut source);
    let live = region.stats().live();
    let mut left = Vec::new();
    for n in 0.. {
        let other = Region::new();
        let to = RegionHost::new(&other, &t.descs);
        let copied = panics_at(n, || copy_out(v.val(), &to, &[]).unwrap_err());
        assert_eq!(region.stats().live(), live, "hook call {n}");
        let Some(error) = copied else {
            let (at, from) = PANICKED.take().unwrap();
            let expected = if source.contains_key(&at) {
                // While it copied.
                0
            } else {
                // While it gave back: the object itself, and its text if
                // that was not found yet.
                1 + u64::from(from <= SLOTS_AT)
            };
            assert_eq!(other.stats().live(), expected, "hook call {n}");
            left.push(expected);
            continue;
        };
        assert_eq!(error, CopyError::ForeignTable);
        assert_eq!(other.stats().live(), 0);
        break;
    }
    // Each of the four levels, at each of the three questions it is asked.
    let given_back: Vec<u64> = left.into_iter().filter(|&n| n > 0).collect();
    assert_eq!(given_back, [2, 1, 1].repeat(4));
}

#[test]
fn a_map_is_compared_by_its_entries() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let mut make = |keys: &[&'static str], last: u32| {
        let entries = keys
            .iter()
            .enumerate()
            .map(|(i, &k)| {
                let tag = if i + 1 == keys.len() { last } else { 0 };
                (k, raw(&mut cx, t.ring, 0, tag, vec![]))
            })
            .collect();
        map(&mut cx, &t, entries)
    };
    let a = make(&["a", "b"], 5);
    let b = make(&["a", "b"], 5);
    let others = [
        make(&["a", "b"], 6),
        make(&["a", "c"], 5),
        make(&["a"], 5),
        make(&[], 0),
    ];
    assert_eq!(a.val().aux(), 2, "a map's number of entries");
    assert!(equal(a.val(), b.val()));
    assert_eq!(hash(a.val()), hash(b.val()));
    for o in &others {
        assert!(!equal(a.val(), o.val()));
        assert_ne!(hash(a.val()), hash(o.val()));
    }
    // A cursor that nobody gave out.
    use ryo_rt::cmp::Bodies;
    for state in [[2, 0], [u64::MAX, 0], [u64::MAX / 2 + 1, 7]] {
        let mut at = MapCursor { state };
        assert!(OwnerBodies.next_entry(a.val(), &mut at).is_none());
    }
    // An object with an empty body is no map of a type with hooks.
    assert_eq!(
        ryo_rt::cmp::testing::TestBodies::new()
            .map(&mut host.cx(), &t.descs[t.map], vec![])
            .unwrap_err(),
        WriteError::WrongBody
    );
}

/// Waits once, as a call that needs the database does.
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

/// A host whose function values yield `<n>`, by their number: an even one
/// at once, an odd one after a wait; 9 fails after its wait.
fn calling<'r>(region: &'r Region, t: &'r Table) -> TestHost<'r> {
    TestHost::over(region, &t.descs).with_call(Box::new(move |f, _| {
        let n = f.closure_function().unwrap();
        let mut host = RegionHost::new(region, &t.descs);
        let v = Value::Obj(text(&mut host.cx(), &format!("<{n}>")));
        if n % 2 == 0 {
            return TestReply::Done(v);
        }
        TestReply::Waiting(Box::pin(async move {
            pause().await;
            if n == 9 {
                let f = Fault::new(FaultKind::Expectation, "no such part");
                return Completion::Failed(Failure::Fault(f));
            }
            Completion::Ready(v)
        }))
    }))
}

/// A ring of a text, the functions of `numbers`, and null.
fn deferred<'r>(cx: &mut NativeCx<'_, 'r>, t: &Table, numbers: &[u32]) -> Owned<'r> {
    let mut parts = vec![Some(text(cx, "a"))];
    for &n in numbers {
        let descs = cx.descs();
        let f = NewObj::closure(cx, &descs[t.deferred], n).unwrap();
        parts.push(Some(f.finish().unwrap()));
    }
    parts.push(None);
    raw(cx, t.ring, 0, 5, parts)
}

#[test]
fn a_raw_body_is_written_by_its_hook_across_its_waits() {
    let t = table();
    let region = Region::new();
    {
        let mut host = calling(&region, &t);
        let mut cx = NativeCx::new(&mut host);
        for (numbers, waits, want) in [
            (&[][..], 0, Some("5,a,null")),
            (&[2], 0, Some("5,a,<2>,null")),
            (&[1, 2, 3], 2, Some("5,a,<1>,<2>,<3>,null")),
            (&[1, 9, 2], 2, None),
        ] {
            let v = deferred(&mut cx, &t, numbers);
            let kept = v.clone();
            let mut step = cx.write_owned(v, Format::Json, Output::new());
            let mut waited = 0;
            while let WriteStep::Waiting(pending) = step {
                waited += 1;
                assert_eq!(kept.val().count(), 2, "the write holds its count");
                let next = block_on(pending.wait());
                step = cx.go_on(next);
            }
            match (step, want) {
                (WriteStep::Done(out), Some(want)) => {
                    assert_eq!(out.as_bytes(), want.as_bytes());
                }
                (WriteStep::Failed(Failure::Fault(f)), None) => {
                    assert_eq!(f.kind, FaultKind::Expectation);
                }
                (step, want) => panic!("{step:?}, not {want:?}"),
            }
            assert_eq!(waited, waits);
            assert_eq!(kept.val().count(), 1);
        }
        // Dropped at its first wait, and between its two.
        let v = deferred(&mut cx, &t, &[1, 3]);
        let WriteStep::Waiting(first) = cx.write_owned(v.clone(), Format::Json, Output::new())
        else {
            panic!("it waits")
        };
        {
            let mut f = pin!(first.wait());
            let mut task = Context::from_waker(Waker::noop());
            assert!(f.as_mut().poll(&mut task).is_pending());
            assert_eq!(v.val().count(), 2);
        }
        assert_eq!(v.val().count(), 1);
        let WriteStep::Waiting(first) = cx.write_owned(v.clone(), Format::Json, Output::new())
        else {
            panic!("it waits")
        };
        let next = block_on(first.wait());
        let WriteStep::Waiting(second) = cx.go_on(next) else {
            panic!("it waits again")
        };
        drop(second);
        assert_eq!(v.val().count(), 1);
    }
    assert_eq!(region.stats().live(), 0);
}

/// Every count of `v` and of the parts of these tests' bodies below it.
fn counts(v: Val<'_>) -> Vec<u32> {
    let mut all = vec![v.count()];
    if v.desc().id() != DescId::STR || v.aux() & BYTES_FLAG != 0 {
        for p in (0..).map_while(|i| part(v, i)).filter_map(|p| p.as_obj()) {
            all.extend(counts(p));
        }
    }
    all
}

#[test]
fn a_hook_that_panics_in_a_copy_leaves_every_count_as_it_was() {
    let t = table();
    let (region, other) = (Region::new(), Region::new());
    let mut host = RegionHost::new(&region, &t.descs);
    let to = RegionHost::new(&other, &t.descs);
    let mut cx = host.cx();
    let v = sample(&mut cx, &t);
    let (live, before) = (region.stats().live(), counts(v.val()));

    // At every call of a hook, until none panics.
    let mut points = [0; 3];
    for n in 0.. {
        let kept = v.clone();
        match panics_at(n, || make_unique(&mut cx, kept).unwrap()) {
            Some(own) => {
                drop(own);
                break;
            }
            None => points[0] += 1,
        }
        // The count given to the call is given back.
        assert_eq!(counts(v.val()), before);
        assert_eq!(region.stats().live(), live);
    }
    for n in 0.. {
        let copied = panics_at(n, || copy_out(v.val(), &to, &[]).unwrap());
        assert_eq!(counts(v.val()), before);
        match copied {
            Some(copy) => {
                assert_eq!(show(copy.val()), SAMPLE);
                break;
            }
            None => points[1] += 1,
        }
        assert_eq!(other.stats().live(), 0, "what was built is given back");
    }
    let heap = FrozenHeap::new(&t.descs);
    for n in 0.. {
        let frozen = panics_at(n, || heap.freeze(v.val()).unwrap());
        assert_eq!(counts(v.val()), before);
        if let Some(f) = frozen {
            assert_eq!(show(f.val()), SAMPLE);
            break;
        }
        points[2] += 1;
    }
    assert!(points.iter().all(|&n| n >= 3), "{points:?}");
    assert_eq!(other.stats().live(), 0);
    drop(v);
    assert_eq!(region.stats().live(), 0);
}

/// The parent lies in the target region already, so its copy is begun only
/// when a part of it has been copied. A hook that panics then finds that
/// part in nobody's hands.
#[test]
fn a_hook_that_panics_while_a_parent_is_copied_leaves_no_part_behind() {
    let t = table();
    let outer = Region::new();
    let to = RegionHost::new(&outer, &t.descs);
    let inner = Region::new();
    let mut inner_host = RegionHost::new(&inner, &t.descs);
    let mut short = RegionHost::new(&outer, &t.descs);
    let (mut icx, mut cx) = (inner_host.cx(), short.cx());
    for flagged in [false, true] {
        let already = text(&mut cx, "already here");
        let (first, second) = (text(&mut icx, "first"), sample(&mut icx, &t));
        let parts = vec![
            Some(already.clone()),
            None,
            Some(first),
            Some(already.clone()),
            Some(second),
        ];
        let v = if flagged {
            raw(&mut cx, DescId::STR, BYTES_FLAG | 8, 0, parts)
        } else {
            raw(&mut cx, t.ring, 0, 0, parts)
        };
        let want = format!(r#"0["already here", null, "first", "already here", {SAMPLE}]"#);
        let before = (counts(v.val()), outer.stats().live(), inner.stats().live());
        let (mut points, mut of_parent) = (0, 0);
        for n in 0.. {
            let copied = panics_at(n, || copy_out(v.val(), &to, &[]).unwrap());
            if let Some(copy) = copied {
                assert_eq!(show(copy.val()), want);
                break;
            }
            points += 1;
            let (at, _) = PANICKED.take().unwrap();
            of_parent += usize::from(at == v.val().as_ptr().addr().get());
            assert_eq!(
                (counts(v.val()), outer.stats().live(), inner.stats().live()),
                before,
                "hook call {n}"
            );
        }
        // Its size, its slots to copy, those before the part and its own walk.
        assert!(points > of_parent && of_parent >= 6, "{of_parent}");
        drop((v, already));
        assert_eq!((outer.stats().live(), inner.stats().live()), (0, 0));
    }
}

/// The objects that `v` reaches, each with its references: the offset of the
/// slot, and the object. A list has no hook: its elements are at 0.
fn graph(v: Val<'_>, into: &mut HashMap<usize, Vec<(usize, usize)>>) {
    let refs: Vec<(usize, Val<'_>)> = if let Some(n) = v.list_len() {
        (0..n)
            .filter_map(|i| Some((0, v.list_get(i)?.as_obj()?)))
            .collect()
    } else if v.desc().id() == DescId::STR && v.aux() & BYTES_FLAG == 0 {
        vec![]
    } else {
        (0..)
            .map_while(|i| Some((i, part(v, i)?)))
            .filter_map(|(i, p)| Some((SLOTS_AT + 8 * i, p.as_obj()?)))
            .collect()
    };
    let at = |v: Val<'_>| v.as_ptr().addr().get();
    into.insert(at(v), refs.iter().map(|&(o, p)| (o, at(p))).collect());
    for (_, p) in refs {
        graph(p, into);
    }
}

#[test]
fn a_hook_that_panics_in_a_release_costs_its_own_object_only() {
    let t = table();
    let mut points = 0;
    let mut sizes = HashSet::new();
    for n in 0.. {
        let region = Region::new();
        let mut host = RegionHost::new(&region, &t.descs);
        let mut cx = host.cx();
        // Beside the sample, two values that no panic of its hooks reaches.
        let (a, b) = (text(&mut cx, "a"), text(&mut cx, "b"));
        let v = sample(&mut cx, &t);
        let mut list = NewObj::list(&mut cx, &t.descs[t.strs], 2).unwrap();
        list.push(a).unwrap();
        list.push(b).unwrap();
        let list = list.finish().unwrap();
        let v = raw(&mut cx, t.ring, 0, 0, vec![Some(v), Some(list)]);
        let mut held = HashMap::new();
        graph(v.val(), &mut held);
        assert_eq!(region.stats().live(), held.len() as u64);
        if panics_at(n, || drop(v)).is_some() {
            assert_eq!(region.stats().live(), 0);
            break;
        }
        points += 1;
        let stats = region.stats();
        // What is left: the object whose hook panicked, and what its slots
        // hold that it was not yet asked for. Every other object is freed,
        // once.
        let mut left = HashSet::new();
        let mut walk = vec![PANICKED.take().unwrap()];
        while let Some((at, from)) = walk.pop() {
            if left.insert(at) {
                let refs = held[&at].iter().filter(|&&(o, _)| o >= from);
                walk.extend(refs.map(|&(_, p)| (p, 0)));
            }
        }
        assert_eq!(stats.live(), left.len() as u64, "hook call {n}");
        assert_eq!(stats.freed, (held.len() - left.len()) as u64);
        sizes.insert(left.len());
        // The region goes on working, and ends.
        drop(sample(&mut cx, &t));
        assert_eq!(region.stats().live(), stats.live());
    }
    assert!(points >= 6, "{points}");
    // From nothing found yet to nothing left to find.
    assert!(sizes.contains(&11) && sizes.contains(&1), "{sizes:?}");
}

/// The hook of one type never reads the body of another, not even where
/// safe code asks it to.
#[test]
fn an_equality_hook_is_given_two_values_of_its_own_type() {
    use ryo_rt::cmp::Bodies;
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let ring = raw(&mut cx, t.ring, 0, 0, vec![None]);
    let empty = text(&mut cx, "");
    let of_map = map(&mut cx, &t, vec![]);
    for other in [&empty, &of_map] {
        for (a, b) in [(&ring, other), (other, &ring)] {
            let mut at = MapCursor::START;
            let step = OwnerBodies.eq_step(a.val(), b.val(), &mut at);
            assert!(matches!(step, Err(CmpError::Mismatch)), "{step:?}");
            assert_eq!(OwnerBodies.eq_owned(a.val(), b.val()), None);
        }
    }
    let two = [(); 2].map(|()| raw(&mut cx, t.ring, 0, 3, vec![]));
    assert_eq!(
        OwnerBodies.eq_owned(two[0].val(), two[1].val()),
        Some(true),
        "a type's own values are still compared"
    );

    // Values of two tables, in which one number stands for two types: one
    // with these hooks, the other without, whose objects are smaller.
    let data = |encodable| Kind::Opaque {
        class: OpaqueClass::Data {
            encodable,
            constant_time: false,
        },
    };
    let mut first = DescBuilder::new();
    let id = first.add("Ring", data(true));
    first.set_hooks(id, &RING).unwrap();
    first.set_hooks(DescId::HTML, &RING).unwrap();
    let first = first.build().unwrap();
    let mut second = DescBuilder::new();
    assert_eq!(second.add("Other", data(true)), id);
    let second = second.build().unwrap();
    for id in [id, DescId::HTML] {
        let mut host = RegionHost::new(&region, &first);
        let a = raw(&mut host.cx(), id, 0, 0, vec![None]);
        let mut host = RegionHost::new(&region, &second);
        let b = ryo_rt::cmp::testing::owner_object(&mut host.cx(), &second[id]).unwrap();
        let (x, y) = (Item::Obj(a.val()), Item::Obj(b.val()));
        assert_eq!(cmp::eq(&OwnerBodies, x, y), Err(CmpError::Mismatch));
        assert_eq!(cmp::eq(&OwnerBodies, y, x), Err(CmpError::Mismatch));
    }
}

#[test]
fn hooks_with_slots_are_not_for_maps_and_strings() {
    static SLOTS: OwnerHooks = OwnerHooks::slots();
    static EQUALITY: OwnerHooks = RAW.with_equality(equal_step, hash_step);
    static WRITES: OwnerHooks = RAW.with_write(write_ring);
    let refused = |of_map: bool, hooks| {
        let mut b = DescBuilder::new();
        let str_ = TyRef::of(DescId::STR);
        let id = if of_map {
            b.add(
                "map<str, str>",
                Kind::Map {
                    key: str_,
                    value: str_,
                },
            )
        } else {
            DescId::BYTES
        };
        b.set_hooks(id, hooks).unwrap();
        match b.build() {
            Err(DescError::HooksNotAllowed { why, .. }) => Some(why),
            Ok(_) => None,
            Err(e) => panic!("{e}"),
        }
    };
    assert_eq!(refused(true, &SLOTS), Some(HooksRefused::Form));
    assert_eq!(refused(false, &SLOTS), Some(HooksRefused::Form));
    assert_eq!(refused(true, &EQUALITY), Some(HooksRefused::Unused));
    assert_eq!(refused(false, &EQUALITY), Some(HooksRefused::Unused));
    assert_eq!(refused(false, &MAP), Some(HooksRefused::Unused));
    assert_eq!(refused(false, &WRITES), Some(HooksRefused::Unused));
    assert_eq!(refused(true, &WRITES), None);
    assert_eq!(refused(true, &MAP), None);
    assert_eq!(refused(false, &ROPE), None);
}
