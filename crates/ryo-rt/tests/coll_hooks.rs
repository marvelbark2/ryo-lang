//! The body of a map as the rest of the crate sees it, through its hooks:
//! every walk over it, alone and nested, finished or dropped half built, and
//! nothing left behind; a nested hook that panics, a copy refused half way,
//! and cursors that nobody gave out. Maps of handles have a file of their
//! own, `coll_handles.rs`.

#![warn(clippy::undocumented_unsafe_blocks)]

mod coll_support;

use core::cell::Cell;
use core::ptr::NonNull;
use std::panic::{AssertUnwindSafe, catch_unwind};

use coll_support::*;
use ryo_rt::abi::{Item, NativeCx, NewObj, Owned, Val, Value};
use ryo_rt::cmp::{Bodies, MapCursor};
use ryo_rt::coll::testing::{check_map, map_block};
use ryo_rt::coll::{
    AscendingBuilder, MapBuilder, MapIter, MapMut, MapRef, map_from_entries, map_with,
};
use ryo_rt::desc::{
    DescId, DescTable, FieldDecl, Kind, OpaqueClass, OwnerBodies, OwnerHooks, Ret, TyRef,
};
use ryo_rt::handle::{Resource, new_object};
use ryo_rt::layout::ObjHeader;
use ryo_rt::rc::{CopyError, copy_out, make_unique};
use ryo_rt::region::{FrozenHeap, Region, RegionHost};

/// Sizes in both forms of the block.
const SIZES: &[u64] = if cfg!(miri) {
    &[0, 2, 33]
} else {
    &[0, 1, 7, 33, 200]
};

/// A map of `ty` with `n` entries from samples.
fn filled<'r>(cx: &mut NativeCx<'_, 'r>, ty: DescId, n: u64) -> Owned<'r> {
    let descs = cx.descs();
    let Kind::Map { key, value } = descs[ty].kind() else {
        unreachable!()
    };
    let mut b = MapBuilder::new(cx, &descs[ty]).unwrap();
    for i in 0..n {
        let k = if key.nullable && i == 1 {
            Value::Null
        } else {
            sample(cx, key.desc, i)
        };
        let v = if value.nullable && i % 3 == 0 {
            Value::Null
        } else {
            sample(cx, value.desc, i)
        };
        b.push(cx, k, v).unwrap();
    }
    b.finish()
}

/// References in keys, in values, in both and in neither, nullable and not.
fn map_types(t: &Types) -> Vec<DescId> {
    if cfg!(miri) {
        return vec![t.int_maybe_int, t.str_int, t.int_point, t.str_maybe_str];
    }
    vec![
        t.int_int,
        t.int_maybe_int,
        t.str_int,
        t.maybe_str_int,
        t.str_maybe_str,
        t.maybe_float_str,
        t.floats_int,
        t.int_point,
        t.str_map,
    ]
}

/// The walks of every operation, over maps with references in keys, values,
/// both and neither.
#[test]
fn every_map_is_copied_frozen_and_released_whole() {
    let t = types();
    let (region, other) = (Region::new(), Region::new());
    let mut host = RegionHost::new(&region, &t.descs);
    let to = RegionHost::new(&other, &t.descs);
    let mut cx = host.cx();
    for ty in map_types(t) {
        for &n in SIZES {
            if cfg!(miri) && n > 2 && ty != t.str_maybe_str {
                continue;
            }
            let m = filled(&mut cx, ty, n);
            check_map(m.val()).unwrap();
            let want = shown(&m);
            let live = region.stats().live();

            let copy = copy_out(m.val(), &to, &[]).unwrap();
            check_map(copy.val()).unwrap();
            assert_eq!(shown(&copy), want);
            assert_eq!(other.stats().live(), live, "each object once");
            assert!(equal(m.val(), copy.val()));
            assert_eq!(hash(m.val()), hash(copy.val()));
            // The copy is a map like any other.
            let mut to_host = RegionHost::new(&other, &t.descs);
            let mut to_cx = to_host.cx();
            let mut copy = copy;
            let k = sample(&mut to_cx, key_of(&t.descs, ty), n + 1);
            let v = value_of(&mut to_cx, &t.descs, ty, n + 1);
            let mut var = MapMut::of(&to_cx, &mut copy).unwrap();
            var.insert(&mut to_cx, k, v).unwrap();
            check_map(copy.val()).unwrap();
            drop(copy);
            assert_eq!(other.stats().live(), 0);

            let heap = FrozenHeap::new(&t.descs);
            let frozen = heap.freeze(m.val()).unwrap();
            assert_eq!(heap.objects(), live);
            check_map(frozen.val()).unwrap();
            assert_eq!(show(Item::Obj(frozen.val())), want);

            let kept = m.clone();
            let own = make_unique(&mut cx, m).unwrap();
            assert_eq!(region.stats().live(), live + 1, "one level is copied");
            check_map(own.val()).unwrap();
            assert_eq!(show(Item::Obj(own.val())), want);
            drop(kept);
            assert_eq!(shown(&own.into_owned()), want);
            assert_eq!(region.stats().live(), 0);
        }
    }
}

fn key_of(descs: &DescTable, ty: DescId) -> DescId {
    match descs[ty].kind() {
        Kind::Map { key, .. } => key.desc,
        _ => unreachable!(),
    }
}

fn value_of<'r>(cx: &mut NativeCx<'_, 'r>, descs: &DescTable, ty: DescId, n: u64) -> Value<'r> {
    match descs[ty].kind() {
        Kind::Map { value, .. } => sample(cx, value.desc, n),
        _ => unreachable!(),
    }
}

/// Threads share a frozen map without a lock, and one that changes it gets
/// a map of its own.
#[test]
fn a_frozen_map_is_read_by_several_workers() {
    let t = types();
    let heap = FrozenHeap::new(&t.descs);
    let n = sized(500, 34) as u64;
    let shared = {
        let region = Region::new();
        let mut host = RegionHost::new(&region, &t.descs);
        let m = filled(&mut host.cx(), t.str_int, n);
        heap.freeze(m.val()).unwrap()
    };
    let want = show(Item::Obj(shared.val()));
    std::thread::scope(|s| {
        for worker in 0..sized(3, 2) as i64 {
            let (want, t) = (&want, &t);
            s.spawn(move || {
                let region = Region::new();
                let mut host = RegionHost::new(&region, &t.descs);
                let mut cx = host.cx();
                let read = MapRef::of(shared.val()).unwrap();
                for i in (0..n).step_by(sized(1, 6)) {
                    let k = sample(&mut cx, DescId::STR, i);
                    let v = sample(&mut cx, DescId::INT, i);
                    let got = read.get(item(&k)).unwrap().unwrap();
                    assert_eq!(show(got), show_value(&v));
                }
                // §6.2: the worker's own variable.
                let mut m = shared.owned();
                let k = str_value(&mut cx, "a worker");
                let mut var = MapMut::of(&cx, &mut m).unwrap();
                var.insert(&mut cx, k, int(worker)).unwrap();
                assert_eq!(m.val().aux() as u64, n + 1);
                check_map(m.val()).unwrap();
                assert_eq!(MapIter::new(shared.owned()).unwrap().count() as u64, n);
                assert_eq!(&show(Item::Obj(shared.val())), want);
                drop(m);
                assert_eq!(region.stats().live(), 0);
            });
        }
    });
}

/// `map<int, map<...>?>`, a type that contains itself.
fn nested_type() -> (DescTable, DescId) {
    let mut b = Build::new();
    let ty = b.b.reserve("Tree");
    let value = TyRef::nullable(ty);
    b.b.define(ty, Kind::Map { key: INT, value }).unwrap();
    b.b.set_hooks(ty, &ryo_rt::coll::MAP_HOOKS).unwrap();
    (b.b.build().unwrap(), ty)
}

const DEEP: i64 = sized(200_000, 20) as i64;

#[test]
fn maps_of_maps_cost_no_native_stack() {
    let (descs, ty) = nested_type();
    let (region, other) = (Region::new(), Region::new());
    let mut host = RegionHost::new(&region, &descs);
    let to = RegionHost::new(&other, &descs);
    let mut cx = host.cx();
    let chains = [0, 0, 1].map(|end| {
        let mut m = map_from_entries(&mut cx, &descs[ty], [(int(end), Value::Null)]).unwrap();
        for i in 0..DEEP {
            // Every hundredth is large.
            let more = if i % 100 == 99 { 33 } else { 1 };
            let entries = (1..=more).map(|k| (int(k), Value::Null));
            let outer = map_from_entries(&mut cx, &descs[ty], entries).unwrap();
            m = map_with(&mut cx, outer, int(0), Value::Obj(m)).unwrap();
        }
        m
    });
    let [a, b, c] = &chains;
    let copy = copy_out(a.val(), &to, &[]).unwrap();
    let heap = FrozenHeap::new(&descs);
    let frozen = heap.freeze(a.val()).unwrap();
    assert_eq!(heap.objects(), DEEP as u64 + 1);
    assert_eq!(other.stats().live(), DEEP as u64 + 1);
    assert!(equal(a.val(), b.val()) && equal(copy.val(), frozen.val()));
    assert!(!equal(a.val(), c.val()));
    assert_eq!(hash(a.val()), hash(b.val()));
    drop(copy);
    drop(chains);
    assert_eq!((region.stats().live(), other.stats().live()), (0, 0));
}

/// A builder, a loop and a failed insertion give back what they hold,
/// wherever they stop.
#[test]
fn a_map_dropped_half_built_gives_everything_back() {
    with!(|t, region, cx| {
        for ty in map_types(t) {
            for &n in SIZES {
                if cfg!(miri) && n > 2 && ty != t.str_maybe_str {
                    continue;
                }
                let entries: Vec<_> = (0..n)
                    .map(|i| {
                        let k = sample(&mut cx, key_of(&t.descs, ty), i);
                        (k, value_of(&mut cx, &t.descs, ty, i))
                    })
                    .collect();
                let mut b =
                    MapBuilder::with_capacity(&mut cx, &t.descs[ty], sized(300, 40)).unwrap();
                for (k, v) in entries {
                    b.push(&mut cx, k, v).unwrap();
                }
                drop(b);
                assert_eq!(region.stats().live(), 0);
                let m = filled(&mut cx, ty, n);
                let mut b = AscendingBuilder::new(&mut cx, &t.descs[ty]).unwrap();
                for (k, v) in MapIter::new(m).unwrap().take(n as usize / 2 + 1) {
                    b.push(&mut cx, k, v).unwrap();
                }
                drop(b);
                assert_eq!(region.stats().live(), 0);
            }
        }
    });
}

// A nested opaque body whose hooks panic when they are told to: 24 bytes,
// with one slot at 16.

thread_local! {
    /// The calls of a hook left until one panics.
    static CALLS_LEFT: Cell<Option<usize>> = const { Cell::new(None) };
}

fn called() {
    if let Some(n) = CALLS_LEFT.get() {
        CALLS_LEFT.set(n.checked_sub(1));
        assert!(n != 0, "a hook that panics");
    }
}

/// Runs `f` with the hook call number `n`, from 0, panicking: what `f`
/// yields if none did.
fn panics_at<T>(n: usize, f: impl FnOnce() -> T) -> Option<T> {
    CALLS_LEFT.set(Some(n));
    let r = catch_unwind(AssertUnwindSafe(f));
    CALLS_LEFT.set(None);
    r.ok()
}

unsafe fn size(_: NonNull<ObjHeader>) -> usize {
    called();
    24
}

unsafe fn next_ref(_: NonNull<ObjHeader>, from: usize) -> Option<usize> {
    called();
    (from <= 16).then_some(16)
}

static WRAP: OwnerHooks =
    // SAFETY: every object of `Wrap` is made by `wrap`: 24 bytes, with a
    // count at 16; the hooks read nothing.
    unsafe { OwnerHooks::raw(size, next_ref) };

struct Nested {
    descs: DescTable,
    wrap: DescId,
    /// `map<str, Wrap>`
    wraps: DescId,
    /// `map<str, () -> int>`
    functions: DescId,
    socket: DescId,
    lambda: DescId,
}

fn nested() -> Nested {
    let mut b = Build::new();
    let class = |class| Kind::Opaque { class };
    let wrap = b.b.add(
        "Wrap",
        class(OpaqueClass::Data {
            encodable: false,
            constant_time: false,
        }),
    );
    b.b.set_hooks(wrap, &WRAP).unwrap();
    let socket = b.b.add("Socket", class(OpaqueClass::Handle));
    let function = b.b.add(
        "() -> int",
        Kind::Function {
            params: [].into(),
            result: Ret::Value(INT),
        },
    );
    let lambda = b.b.add(
        "a lambda",
        Kind::Closure {
            function,
            captures: [FieldDecl::new("s", TyRef::nullable(socket))].into(),
        },
    );
    Nested {
        wraps: b.map(STR, TyRef::of(wrap)),
        functions: b.map(STR, TyRef::of(function)),
        descs: b.b.build().unwrap(),
        wrap,
        socket,
        lambda,
    }
}

fn wrap<'r>(cx: &mut NativeCx<'_, 'r>, t: &Nested, inner: Owned<'r>) -> Owned<'r> {
    let descs = cx.descs();
    let p = cx.alloc(&descs[t.wrap], 24);
    // SAFETY: a fresh block of 24 bytes; the slot gets a count, and the one
    // count of the object goes to the caller.
    unsafe {
        let slot = p.as_ptr().cast::<u8>().add(16);
        slot.cast::<*mut ObjHeader>()
            .write(inner.into_raw().as_ptr());
        Owned::from_raw(p)
    }
}

/// `n` entries, each a text for its key and one inside its value.
fn wraps<'r>(cx: &mut NativeCx<'_, 'r>, t: &Nested, n: i64) -> Owned<'r> {
    let entries: Vec<_> = (0..n)
        .map(|i| {
            let (k, inner) = (str_value(cx, &format!("{i:02}")), text(cx, "inner"));
            (k, Value::Obj(wrap(cx, t, inner)))
        })
        .collect();
    map_from_entries(cx, &t.descs[t.wraps], entries).unwrap()
}

/// A nested hook that panics costs its own object and what that one holds,
/// never another entry of the map.
#[test]
fn a_nested_hook_that_panics_costs_its_own_value_only() {
    let t = nested();
    for n in [2, 40] {
        if cfg!(miri) && n > 2 {
            continue;
        }
        let mut points = 0;
        for call in 0.. {
            let region = Region::new();
            let mut host = RegionHost::new(&region, &t.descs);
            let mut cx = host.cx();
            let m = wraps(&mut cx, &t, n);
            assert_eq!(region.stats().live(), 1 + 3 * n as u64);
            if panics_at(call, || drop(m)).is_some() {
                assert_eq!(region.stats().live(), 0);
                break;
            }
            points += 1;
            // The value whose hook panicked, with its text if that was not
            // found yet.
            let left = region.stats().live();
            assert!((1..=2).contains(&left), "hook call {call}: {left}");
            // The region goes on working.
            drop(wraps(&mut cx, &t, n));
            assert_eq!(region.stats().live(), left);
        }
        assert!(points >= 2 * n as usize, "{points}");
    }
}

/// The same during a change: the value taken out is the caller's to drop,
/// after the map is whole again.
#[test]
fn a_panic_while_a_value_is_dropped_leaves_the_map_whole() {
    let t = nested();
    for n in [3, 40] {
        let region = Region::new();
        let mut host = RegionHost::new(&region, &t.descs);
        let mut cx = host.cx();
        let mut m = wraps(&mut cx, &t, n);
        let keys: Vec<_> = MapIter::new(m.clone()).unwrap().map(|(k, _)| k).collect();
        let mut var = MapMut::of(&cx, &mut m).unwrap();
        let r = panics_at(0, || {
            let old = var.remove(&mut cx, item(&keys[1])).unwrap();
            drop(old);
        });
        assert!(r.is_none());
        check_map(var.read().val()).unwrap();
        assert_eq!(var.len() as i64, n - 1);
        let inner = text(&mut cx, "new");
        let v = Value::Obj(wrap(&mut cx, &t, inner));
        let key = text(&mut cx, "02");
        let r = panics_at(0, || {
            let k = Value::Obj(key);
            let old = var.insert(&mut cx, k, v).unwrap();
            drop(old);
        });
        assert!(r.is_none());
        check_map(var.read().val()).unwrap();
        assert_eq!(var.len() as i64, n - 1);
        // The whole map, dropped where a new one takes its place.
        let r = panics_at(0, || var.clear(&mut cx).unwrap());
        assert!(r.is_none());
        check_map(m.val()).unwrap();
        assert!(MapRef::of(m.val()).unwrap().is_empty());
    }
}

/// A copy in which a nested hook panics leaves no more of the copy behind
/// than a value and what it holds, and nothing of the map changes.
#[test]
fn a_nested_hook_that_panics_in_a_copy_leaves_the_map_as_it_was() {
    let t = nested();
    for n in [2, 40] {
        let region = Region::new();
        let mut host = RegionHost::new(&region, &t.descs);
        let mut cx = host.cx();
        let m = wraps(&mut cx, &t, n);
        let live = region.stats().live();
        if cfg!(miri) && n > 2 {
            continue;
        }
        for call in 0.. {
            let other = Region::new();
            let to = RegionHost::new(&other, &t.descs);
            let copied = panics_at(call, || copy_out(m.val(), &to, &[]).unwrap());
            assert_eq!(region.stats().live(), live);
            check_map(m.val()).unwrap();
            if let Some(copy) = copied {
                check_map(copy.val()).unwrap();
                drop(copy);
                assert_eq!(other.stats().live(), 0);
                break;
            }
            assert!(other.stats().live() <= 2, "hook call {call}");
        }
        drop(m);
        assert_eq!(region.stats().live(), 0);
    }
}

thread_local! {
    /// How many handles have been closed.
    static CLOSED: Cell<u32> = const { Cell::new(0) };
}

struct Closes;

impl Resource for Closes {
    fn close(self: Box<Self>) {
        CLOSED.set(CLOSED.get() + 1);
    }
}

/// A map with a value that cannot leave its region: the copy is refused half
/// way, whatever stands before and after it, and gives back what it made.
#[test]
fn a_copy_refused_half_way_gives_back_what_it_made() {
    let t = nested();
    let (region, other) = (Region::new(), Region::new());
    let handles = RegionHost::new(&region, &t.descs);
    let mut host = RegionHost::new(&region, &t.descs);
    let to = RegionHost::new(&other, &t.descs);
    let mut cx = host.cx();
    for n in [1, 5, 40] {
        for bad in [0, n / 2, n - 1] {
            if cfg!(miri) && ![(5, 2), (40, 39)].contains(&(n, bad)) {
                continue;
            }
            let entries: Vec<_> = (0..n)
                .map(|i| {
                    let mut f = NewObj::closure(&mut cx, &t.descs[t.lambda], i).unwrap();
                    if i == bad {
                        let socket = &t.descs[t.socket];
                        let s = new_object(&handles, socket, Box::new(Closes)).unwrap();
                        f.set(0, s).unwrap();
                    } else {
                        f.set_null(0).unwrap();
                    }
                    let f = f.finish().unwrap();
                    (str_value(&mut cx, &format!("{i:02}")), Value::Obj(f))
                })
                .collect();
            let m = map_from_entries(&mut cx, &t.descs[t.functions], entries).unwrap();
            let live = region.stats().live();
            let e = copy_out(m.val(), &to, &[]).unwrap_err();
            assert_eq!(e, CopyError::Handle("Socket".into()));
            assert_eq!(other.stats().live(), 0);
            let heap = FrozenHeap::new(&t.descs);
            assert!(heap.freeze(m.val()).is_err());
            assert_eq!(region.stats().live(), live);
            check_map(m.val()).unwrap();
            // One level down is no copy out: the handle has two holders.
            let own = make_unique(&mut cx, m.clone()).unwrap();
            drop(m);
            assert_eq!(region.stats().handles, 1);
            let before = CLOSED.get();
            drop(own);
            assert_eq!((region.stats().live(), region.stats().handles), (0, 0));
            assert_eq!(CLOSED.get(), before + 1, "closed with its last holder");
        }
    }
}

/// Safe code can write any cursor. It gets entries of the map or none, and
/// an iteration that began in the middle ends.
#[test]
fn a_made_up_cursor_reads_the_map_or_nothing() {
    with!(|t, region, cx| {
        for ty in [t.int_int, t.str_maybe_str] {
            for &n in if cfg!(miri) {
                &[3, 33][..]
            } else {
                &[0, 1, 20, 33, 300]
            } {
                if cfg!(miri) && ty == t.int_int {
                    continue;
                }
                let m = filled(&mut cx, ty, n);
                let block = map_block(m.val()).unwrap();
                let read = MapRef::of(m.val()).unwrap();
                let nodes = (block.bytes / 256) as u64;
                let mut words = vec![0, 1, 2, 14, 15, 16, n, n + 1, nodes, u64::MAX];
                words.extend([1 << 31, 1 << 32, (1 << 32) + 1, u64::MAX - 1]);
                if cfg!(miri) {
                    words = vec![0, 1, 16, n, 1 << 32, u64::MAX];
                }
                for &a in &words {
                    for &b in &words {
                        let mut at = MapCursor { state: [a, b] };
                        let mut steps = 0;
                        while let Some((k, _)) = OwnerBodies.next_entry(m.val(), &mut at) {
                            assert!(read.has(k).unwrap());
                            steps += 1;
                            assert!(steps <= n, "[{a}, {b}] of {n} goes round");
                        }
                    }
                }
                let mut at = MapCursor::START;
                let entries = core::iter::from_fn(|| OwnerBodies.next_entry(m.val(), &mut at));
                assert_eq!(entries.count() as u64, n);
            }
        }
        // A cursor of another map, or of this one before it changed.
        let small = squares(&mut cx, t, 0..3);
        let large = squares(&mut cx, t, 0..sized(100, 34) as i64);
        for (from, to) in [(&small, &large), (&large, &small)] {
            let mut at = MapCursor::START;
            while OwnerBodies.next_entry(from.val(), &mut at).is_some() {
                let mut other = MapCursor { state: at.state };
                let read: Option<(Item<'_>, _)> = OwnerBodies.next_entry(to.val(), &mut other);
                if let Some((k, _)) = read {
                    assert!(MapRef::of(to.val()).unwrap().has(k).unwrap());
                }
            }
        }
    });
}

/// A map in a target region that holds a part of a shorter-lived one is not
/// kept by a copy out, however it is nested.
#[test]
fn a_map_of_the_target_region_is_not_kept_with_a_part_that_dies_sooner() {
    let t = types();
    let outer = Region::new();
    let to = RegionHost::new(&outer, &t.descs);
    let copy = {
        let inner = Region::new();
        let mut inner_host = RegionHost::new(&inner, &t.descs);
        let mut short = RegionHost::new(&outer, &t.descs);
        let local = text(&mut inner_host.cx(), "local");
        let mut cx = short.cx();
        let own = text(&mut cx, "own");
        let entries: Vec<_> = (0..40)
            .map(|i| {
                let v = if i == 17 { &local } else { &own };
                (
                    str_value(&mut cx, &format!("{i:02}")),
                    Value::Obj(v.clone()),
                )
            })
            .collect();
        let m = map_from_entries(&mut cx, &t.descs[t.str_str], entries).unwrap();
        assert!(outer.contains(m.val()));
        let copy = copy_out(m.val(), &to, &[]).unwrap();
        assert!(!copy.val().ptr_eq(m.val()));
        copy
    };
    check_map(copy.val()).unwrap();
    let all = |v: Val<'_>| outer.contains(v);
    for (k, v) in MapRef::of(copy.val()).unwrap() {
        assert!(all(k.as_obj().unwrap()) && all(v.as_obj().unwrap()));
    }
    assert!(shown(&copy).contains(r#""17": "local", "18": "own""#));
    drop(copy);
    assert_eq!(outer.stats().live(), 0);
}
