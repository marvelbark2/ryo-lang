//! Regions, counts, frozen values, copies between regions and handles
//! (T-RT-02): values allocated, shared and released with no collector
//! (§6.2(1), §6.2(4)), frozen values shared by every worker, and the
//! handles of §6.1 closed when their region ends.

#![forbid(unsafe_code)]

mod rt02_support;

use std::cell::RefCell;
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;

use rt02_support::*;
use ryo_rt::abi::testing::TestArena;
use ryo_rt::abi::{Item, NativeCx, NewObj, Owned, Val, Value};
use ryo_rt::desc::DescId;
use ryo_rt::handle::{self, HandleError, Resource};
use ryo_rt::layout::{COUNT_FROZEN, Scalar};
use ryo_rt::rc::{CopyError, copy_out, make_unique, release};
use ryo_rt::region::{FrozenHeap, Region, RegionHost};

/// A resource that records when it is closed.
struct Probe {
    name: &'static str,
    log: Rc<RefCell<Vec<String>>>,
    panics: bool,
}

impl Resource for Probe {
    fn close(self: Box<Self>) {
        self.log.borrow_mut().push(format!("close {}", self.name));
        if self.panics {
            panic!("closing {} failed", self.name);
        }
    }
}

fn probe(name: &'static str, log: &Rc<RefCell<Vec<String>>>) -> Box<Probe> {
    Box::new(Probe {
        name,
        log: log.clone(),
        panics: false,
    })
}

fn quiet<R>(f: impl FnOnce() -> R) -> std::thread::Result<R> {
    panic::catch_unwind(AssertUnwindSafe(f))
}

#[test]
fn an_object_is_freed_when_its_last_count_is_given_back() {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let a = s(&mut cx, "hello");
    let b = a.clone();
    assert_eq!(a.val().count(), 2);
    drop(a);
    assert_eq!(b.val().count(), 1);
    assert_eq!(region.stats().live(), 1);
    release(b);
    assert_eq!(region.stats().live(), 0);

    // A record gives back the counts of what it holds; a part held
    // elsewhere lives on.
    let x = s(&mut cx, "x");
    let y = s(&mut cx, "y");
    let kept = x.clone();
    let p = pair(&mut cx, &ids, x, y);
    assert_eq!(region.stats().live(), 3);
    drop(p);
    assert_eq!(region.stats().live(), 1);
    assert_eq!(kept.val().count(), 1);
    assert_eq!(kept.val().str(), Some("x"));
}

#[test]
fn a_freed_block_is_reused_by_the_next_object_of_its_class() {
    let (descs, _) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let a = s(&mut cx, "twenty bytes of text");
    let p = a.val().as_ptr();
    drop(a);
    let b = s(&mut cx, "twenty more of texts");
    assert_eq!(b.val().as_ptr(), p, "the same class takes the freed block");
    drop(b);

    // Objects of every size up to a few hundred bytes, made and dropped in
    // a loop, stay within the first chunks.
    let text = "x".repeat(400);
    for round in 0..50 {
        let held: Vec<Owned<'_>> = (0..400)
            .map(|n| s(&mut cx, &text[..(n + round) % 400]))
            .collect();
        drop(held);
    }
    let st = region.stats();
    assert_eq!(st.live(), 0);
    assert!(st.chunk_bytes <= 512 * 1024, "{st:?}");
}

#[test]
fn large_objects_are_returned_as_soon_as_they_are_freed() {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let big = s(&mut cx, &"y".repeat(40_000));
    assert_eq!(region.stats().large, 1);
    drop(big);
    assert_eq!(region.stats().large, 0);
    // A long list's buffer is large too.
    let n = 10_000;
    let xs: Vec<i64> = (0..n).collect();
    let l = ints(&mut cx, ids.ints, &xs);
    assert_eq!(region.stats().large, 1);
    drop(l);
    assert_eq!(region.stats().large, 0);
    assert_eq!(region.stats().live(), 0);
}

/// Releasing walks with an explicit stack: a chain of a million records
/// is released on a thread with a small native stack.
#[test]
fn a_deep_chain_is_released_without_recursion() {
    let n = if cfg!(miri) { 2_000 } else { 1_000_000 };
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let (descs, ids) = table();
            let region = Region::new();
            let mut host = RegionHost::new(&region, &descs);
            let mut cx = host.cx();
            let head = chain(&mut cx, &ids, n).unwrap();
            assert_eq!(region.stats().live(), n as u64);
            drop(head);
            assert_eq!(region.stats().live(), 0);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_long_list_of_records_is_released_with_everything_it_holds() {
    let n = if cfg!(miri) { 300 } else { 100_000 };
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let shared = s(&mut cx, "shared");
    let mut held = Vec::with_capacity(n);
    for i in 0..n {
        let l = if i % 2 == 0 {
            let desc = &cx.descs()[ids.line];
            let mut r = NewObj::fields(&mut cx, desc).unwrap();
            r.set(line::SKU, shared.clone()).unwrap();
            r.set_scalar(line::QTY, Scalar::Int(i as i64)).unwrap();
            r.finish().unwrap()
        } else {
            line(&mut cx, &ids, "own", i as i64)
        };
        held.push(l);
    }
    let ls = lines(&mut cx, &ids, held);
    assert_eq!(shared.val().count() as usize, 1 + n / 2);
    drop(ls);
    assert_eq!(shared.val().count(), 1);
    drop(shared);
    assert_eq!(region.stats().live(), 0);
}

/// An object refers only to its own region or a longer-lived one. A value
/// of a shorter-lived region that holds an object of a longer-lived one
/// gives its count back when released; if its count is never given back,
/// the object it holds is kept until its own region ends.
#[test]
fn a_shorter_region_holds_counts_of_a_longer_one() {
    let (descs, ids) = table();
    let outer = Region::new();
    let mut outer_host = RegionHost::new(&outer, &descs);
    let mut ocx = outer_host.cx();
    let name = s(&mut ocx, "name");
    {
        let inner = Region::new();
        let mut inner_host = RegionHost::new(&inner, &descs);
        let mut icx = inner_host.cx();
        let local = s(&mut icx, "local");
        let p = pair(&mut icx, &ids, name.clone(), local);
        assert!(inner.contains(p.val()) && outer.contains(name.val()));
        assert_eq!(name.val().count(), 2);
        drop(p);
        assert_eq!(name.val().count(), 1);
        let local = s(&mut icx, "again");
        std::mem::forget(pair(&mut icx, &ids, name.clone(), local));
    }
    assert_eq!(name.val().count(), 2, "a count never given back stays");
    assert_eq!(name.val().str(), Some("name"));
}

#[test]
fn objects_of_another_host_are_released_but_left_to_it() {
    let (descs, ids) = table();
    let arena = TestArena::new();
    let mut host = arena.host(&descs);
    let mut cx = NativeCx::new(&mut host);
    let a = s(&mut cx, "a");
    let b = s(&mut cx, "b");
    let kept = a.clone();
    let p = pair(&mut cx, &ids, a, b);
    drop(p);
    assert_eq!(
        kept.val().count(),
        1,
        "the record gave its count of `a` back"
    );
    let mut u = make_unique(&mut cx, kept).unwrap();
    assert_eq!(u.val().str(), Some("a"));
    let xs = ints(&mut cx, ids.ints, &[1]);
    let mut v = make_unique(&mut cx, xs).unwrap();
    v.as_mut()
        .push(&mut cx, ryo_rt::abi::Value::Scalar(Scalar::Int(2)))
        .unwrap();
    assert_eq!(read_ints(v.val()), [1, 2]);
    let _ = u.as_mut();
}

#[test]
fn frozen_values_are_never_counted_and_every_thread_reads_them() {
    let (descs, ids) = table();
    let heap = FrozenHeap::new(&descs);
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();

    let x = s(&mut cx, "x");
    let p = pair(&mut cx, &ids, x.clone(), x);
    let frozen = heap.freeze(p.val()).unwrap();
    drop(p);
    assert_eq!(region.stats().live(), 0, "the source is the region's own");
    assert_eq!(heap.objects(), 2, "a part reached twice is frozen once");
    let v = frozen.val();
    assert_eq!(v.count(), COUNT_FROZEN);
    let a = v.field(0).unwrap().as_obj().unwrap();
    let b = v.field(1).unwrap().as_obj().unwrap();
    assert!(a.ptr_eq(b));
    assert_eq!(a.count(), COUNT_FROZEN);
    assert!(heap.contains(v) && heap.contains(a));

    // Counting a frozen value does nothing.
    let o = frozen.owned();
    let o2 = o.clone();
    drop((o, o2));
    assert_eq!(frozen.val().count(), COUNT_FROZEN);

    // Stored in a region object, it is not released with it.
    let source = s(&mut cx, "fs");
    let fs = heap.freeze(source.val()).unwrap();
    drop(source);
    assert_eq!(region.stats().live(), 0);
    let y = s(&mut cx, "y");
    let q = pair(&mut cx, &ids, fs.owned(), y);
    drop(q);
    assert_eq!(region.stats().live(), 0);
    assert_eq!(fs.val().str(), Some("fs"));
    assert_eq!(fs.val().count(), COUNT_FROZEN);

    // An update of a frozen value changes a copy.
    let mut u = make_unique(&mut cx, frozen.owned()).unwrap();
    let z = s(&mut cx, "z");
    u.as_mut()
        .set_field(&mut cx, 1, ryo_rt::abi::Value::Obj(z))
        .unwrap();
    assert_eq!(
        frozen.val().field(1).unwrap().as_obj().unwrap().str(),
        Some("x")
    );
    drop(u);

    // Freezing what is already frozen in this heap keeps it.
    let w = s(&mut cx, "w");
    let r = pair(&mut cx, &ids, fs.owned(), w);
    let before = heap.objects();
    let fr = heap.freeze(r.val()).unwrap();
    assert_eq!(heap.objects(), before + 2, "the pair and `w`, not `fs`");
    assert!(
        fr.val()
            .field(0)
            .unwrap()
            .as_obj()
            .unwrap()
            .ptr_eq(fs.val())
    );

    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(move || {
                let v = frozen.val();
                let o = frozen.owned();
                assert_eq!(o.val().field(0).unwrap().as_obj().unwrap().str(), Some("x"));
                drop(o);
                assert_eq!(v.count(), COUNT_FROZEN);
            });
        }
    });
}

#[test]
fn copy_out_moves_a_value_to_another_region_with_its_sharing() {
    let (descs, ids) = table();
    let heap = FrozenHeap::new(&descs);
    let outer = Region::new();
    let outer_host = RegionHost::new(&outer, &descs);
    let mut ocx_host = RegionHost::new(&outer, &descs);
    let mut ocx = ocx_host.cx();
    let already = s(&mut ocx, "already here");
    let fz = s(&mut ocx, "frozen");
    let fz = heap.freeze(fz.val()).unwrap();

    let copy;
    {
        let inner = Region::new();
        let mut inner_host = RegionHost::new(&inner, &descs);
        let mut icx = inner_host.cx();
        let a = s(&mut icx, "a");
        let shared = pair(&mut icx, &ids, a.clone(), a);
        let l0 = line(&mut icx, &ids, "tea", 1);
        let ls = lines(&mut icx, &ids, vec![l0]);
        let c = cart(&mut icx, &ids, 3, ls);
        let mixed = pair(&mut icx, &ids, already.clone(), fz.owned());
        let before = outer.stats().allocated;
        let shared_copy = copy_out(shared.val(), &outer_host, &[]).unwrap();
        assert_eq!(
            outer.stats().allocated - before,
            2,
            "the pair and one string"
        );
        let a0 = shared_copy.val().field(0).unwrap().as_obj().unwrap();
        assert!(a0.ptr_eq(shared_copy.val().field(1).unwrap().as_obj().unwrap()));
        assert_eq!(a0.count(), 2);
        assert!(outer.contains(a0));

        let mixed_copy = copy_out(mixed.val(), &outer_host, &[&heap]).unwrap();
        let m = mixed_copy.val();
        assert!(
            m.field(0).unwrap().as_obj().unwrap().ptr_eq(already.val()),
            "kept"
        );
        assert!(
            m.field(1).unwrap().as_obj().unwrap().ptr_eq(fz.val()),
            "kept"
        );
        assert_eq!(already.val().count(), 3, "`already`, `mixed` and its copy");

        copy = copy_out(c.val(), &outer_host, &[]).unwrap();
        drop((shared, shared_copy, c, mixed, mixed_copy));
        assert_eq!(inner.stats().live(), 0);
    }
    // The inner region has ended; the copy is the outer region's.
    let ls = copy.val().field(cart::LINES).unwrap().as_obj().unwrap();
    assert_eq!(read_lines(ls), [("tea".to_string(), 1)]);
    assert!(outer.contains(copy.val()) && outer.contains(ls));
    drop(copy);
    assert_eq!(already.val().count(), 1);
}

#[test]
fn a_value_holding_a_handle_cannot_be_copied_or_frozen() {
    let (descs, ids) = table();
    let log = Rc::new(RefCell::new(Vec::new()));
    let heap = FrozenHeap::new(&descs);
    let region = Region::new();
    let other = Region::new();
    let other_host = RegionHost::new(&other, &descs);
    let h_host = RegionHost::new(&region, &descs);
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let h = handle::new_object(&h_host, &descs[ids.stream], probe("h", &log)).unwrap();
    let a = s(&mut cx, "a");
    let desc = &descs[ids.streams];
    let mut l = NewObj::list(&mut cx, desc, 1).unwrap();
    l.push(h.clone()).unwrap();
    let hs = l.finish().unwrap();
    let b = s(&mut cx, "b");
    let p = pair(&mut cx, &ids, a, b);

    assert_eq!(
        copy_out(hs.val(), &other_host, &[]).unwrap_err(),
        CopyError::Handle("stream<str>".into())
    );
    assert_eq!(other.stats().live(), 0, "the partial copy was released");
    assert!(matches!(heap.freeze(h.val()), Err(CopyError::Handle(_))));
    assert_eq!(
        make_unique(&mut cx, h.clone()).unwrap_err(),
        CopyError::Handle("stream<str>".into()),
        "a shared handle has no copy to update"
    );
    assert!(log.borrow().is_empty(), "the handle is still open");
    assert_eq!(region.open_handles(), 1);

    // A value of another table is refused.
    let (descs2, _) = table();
    let foreign_host = RegionHost::new(&other, &descs2);
    assert_eq!(
        copy_out(p.val(), &foreign_host, &[]).unwrap_err(),
        CopyError::ForeignTable
    );
    assert_eq!(
        handle::new_object(&foreign_host, &descs[ids.stream], probe("x", &log)).unwrap_err(),
        HandleError::ForeignTable
    );
    assert_eq!(
        handle::new_object(&h_host, &descs[DescId::STR], probe("y", &log)).unwrap_err(),
        HandleError::NotAHandle
    );
}

#[test]
fn a_handle_is_closed_when_its_object_is_released() {
    let (descs, ids) = table();
    let log = Rc::new(RefCell::new(Vec::new()));
    let region = Region::new();
    let host = RegionHost::new(&region, &descs);
    let h = handle::new_object(&host, &descs[ids.stream], probe("file", &log)).unwrap();
    let id = handle::id_of(h.val()).unwrap();
    assert!(region.is_open(id));
    let h2 = h.clone();
    drop(h);
    assert!(region.is_open(id) && log.borrow().is_empty());
    drop(h2);
    assert_eq!(*log.borrow(), ["close file"]);
    assert!(!region.is_open(id));
    assert_eq!(region.open_handles(), 0);
    assert_eq!(region.stats().live(), 0);

    // Inside a list: closed when the list is released.
    let mut cx_host = RegionHost::new(&region, &descs);
    let mut cx = cx_host.cx();
    let a = handle::new_object(&host, &descs[ids.stream], probe("a", &log)).unwrap();
    let b = handle::new_object(&host, &descs[ids.stream], probe("b", &log)).unwrap();
    let mut l = NewObj::list(&mut cx, &descs[ids.streams], 2).unwrap();
    l.push(a).unwrap();
    l.push(b).unwrap();
    let hs = l.finish().unwrap();
    drop(hs);
    assert_eq!(
        *log.borrow(),
        ["close file", "close a", "close b"],
        "in element order"
    );
}

#[test]
fn a_region_closes_its_open_handles_in_reverse_order_when_it_ends() {
    let (descs, ids) = table();
    let log = Rc::new(RefCell::new(Vec::new()));
    {
        let region = Region::new();
        let host = RegionHost::new(&region, &descs);
        region.open(probe("a", &log));
        let b = region.open(probe("b", &log));
        region.open(probe("c", &log));
        assert!(region.close(b));
        assert!(!region.close(b), "closed once");
        std::mem::forget(handle::new_object(&host, &descs[ids.stream], probe("d", &log)).unwrap());
        assert_eq!(region.open_handles(), 3);
    }
    assert_eq!(*log.borrow(), ["close b", "close d", "close c", "close a"]);
}

#[test]
fn a_stale_id_never_reaches_a_newer_resource() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let region = Region::new();
    let a = region.open(probe("a", &log));
    assert!(region.close(a));
    let b = region.open(probe("b", &log));
    assert_eq!(a.slot(), b.slot(), "the slot is reused");
    assert_ne!(a, b, "with a new generation");
    assert!(!region.is_open(a) && region.is_open(b));
    assert!(!region.close(a));
    assert!(region.is_open(b));
    assert_eq!(*log.borrow(), ["close a"]);
}

/// A resource with state, reached through its handle.
struct Buffer {
    lines: Vec<String>,
    log: Rc<RefCell<Vec<String>>>,
}

impl Resource for Buffer {
    fn close(self: Box<Self>) {
        self.log
            .borrow_mut()
            .push(format!("close with {}", self.lines.join(",")));
    }
}

#[test]
fn a_resource_is_lent_to_its_module_and_a_close_meanwhile_waits() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let region = Region::new();
    let id = region.open(Box::new(Buffer {
        lines: Vec::new(),
        log: log.clone(),
    }));
    assert_eq!(
        region.with_resource::<Buffer, _>(id, |b| b.lines.push("one".into())),
        Some(())
    );
    assert_eq!(
        region.with_resource::<Probe, _>(id, |_| ()),
        None,
        "not a `Probe`"
    );
    let inner = region.with_resource::<Buffer, _>(id, |b| {
        b.lines.push("two".into());
        assert_eq!(
            region.with_resource::<Buffer, _>(id, |_| ()),
            None,
            "lent already"
        );
        assert!(region.close(id));
        assert!(log.borrow().is_empty(), "closed when it comes back");
        b.lines.len()
    });
    assert_eq!(inner, Some(2));
    assert_eq!(*log.borrow(), ["close with one,two"]);
    assert!(!region.is_open(id));
    assert_eq!(region.with_resource::<Buffer, _>(id, |_| ()), None);
}

#[test]
fn a_close_that_panics_does_not_stop_the_others() {
    let (descs, ids) = table();
    let log = Rc::new(RefCell::new(Vec::new()));
    let region = Region::new();
    region.open(probe("first", &log));
    region.open(Box::new(Probe {
        name: "broken",
        log: log.clone(),
        panics: true,
    }));
    region.open(probe("last", &log));
    let r = quiet(move || drop(region));
    assert!(
        r.is_err(),
        "the panic is resumed once every handle is closed"
    );
    assert_eq!(*log.borrow(), ["close last", "close broken", "close first"]);

    // Released with its object: the memory is freed before the panic
    // resumes.
    log.borrow_mut().clear();
    let region = Region::new();
    let host = RegionHost::new(&region, &descs);
    let h = handle::new_object(
        &host,
        &descs[ids.stream],
        Box::new(Probe {
            name: "h",
            log: log.clone(),
            panics: true,
        }),
    )
    .unwrap();
    assert!(quiet(move || drop(h)).is_err());
    assert_eq!(*log.borrow(), ["close h"]);
    assert_eq!(region.stats().live(), 0);
    assert_eq!(region.open_handles(), 0);
}

// ------------------------------------------- what `copy_out` may keep

/// Whether every object reachable from `v` lives in `region`, each child
/// checked by its address before anything of it is read: run after a
/// shorter region has ended, it never touches that region's memory.
fn reaches_only(region: &Region, v: Val<'_>) -> bool {
    if !region.contains(v) {
        return false;
    }
    let mut stack = vec![v];
    while let Some(v) = stack.pop() {
        let mut children = Vec::new();
        match v.list_len() {
            Some(n) => children.extend((0..n).map(|i| v.list_get(i).unwrap())),
            None => {
                let mut i = 0;
                while let Some(item) = v.field(i) {
                    children.push(item);
                    i += 1;
                }
            }
        }
        for c in children {
            if let Item::Obj(c) = c {
                if !region.contains(c) {
                    return false;
                }
                stack.push(c);
            }
        }
    }
    true
}

/// Runs `check` on `v` if everything it reaches lives in `region`, then
/// gives `v` back. Otherwise `v` reaches memory that is gone: it is
/// forgotten, never read or released, and the test fails.
fn expect_only_in(region: &Region, v: Owned<'_>, check: impl FnOnce(Val<'_>)) {
    if reaches_only(region, v.val()) {
        check(v.val());
        drop(v);
    } else {
        std::mem::forget(v);
        panic!("the copy reaches memory of a region that has ended");
    }
}

/// The two strings of a `Pair`.
fn read_pair(v: Val<'_>) -> (String, String) {
    let f = |i| {
        v.field(i)
            .unwrap()
            .as_obj()
            .unwrap()
            .str()
            .unwrap()
            .to_owned()
    };
    (f(0), f(1))
}

/// An object of the target region held once is changed in place through
/// the context of a shorter region (an `Owned` is covariant), so it holds
/// a value of that region. `copy_out` to its own region must not keep it as
/// it is: the copy would reach the shorter region's memory once that ends.
#[test]
fn copy_out_does_not_keep_a_root_changed_in_place_by_a_shorter_region() {
    let (descs, ids) = table();
    let outer = Region::new();
    let outer_host = RegionHost::new(&outer, &descs);
    let mut ohost = RegionHost::new(&outer, &descs);
    let mut ocx = ohost.cx();
    let a = s(&mut ocx, "a");
    let b = s(&mut ocx, "b");
    let held = pair(&mut ocx, &ids, a, b);
    let copy = {
        let inner = Region::new();
        let mut ihost = RegionHost::new(&inner, &descs);
        let mut icx = ihost.cx();
        let mut u = make_unique(&mut icx, held).unwrap();
        assert!(outer.contains(u.val()), "held once: changed in place");
        let local = s(&mut icx, "local");
        u.as_mut()
            .set_field(&mut icx, 0, Value::Obj(local))
            .unwrap();
        assert!(outer.contains(u.val()));
        assert!(inner.contains(u.val().field(0).unwrap().as_obj().unwrap()));
        let copy = copy_out(u.val(), &outer_host, &[]).unwrap();
        assert!(!copy.val().ptr_eq(u.val()), "copied, not kept");
        let kept_b = copy.val().field(1).unwrap().as_obj().unwrap();
        assert!(
            kept_b.ptr_eq(u.val().field(1).unwrap().as_obj().unwrap()),
            "the part already in the outer region is kept"
        );
        drop(u);
        assert_eq!(inner.stats().live(), 0);
        copy
    };
    expect_only_in(&outer, copy, |v| {
        assert_eq!(read_pair(v), ("local".to_string(), "b".to_string()));
    });
    assert_eq!(outer.stats().live(), 0);
}

/// The same with the changed object below the root: a record of the
/// shorter region holds a list of the target region, whose element was
/// changed in place to hold a string of the shorter region.
#[test]
fn copy_out_does_not_keep_a_part_changed_in_place_by_a_shorter_region() {
    let (descs, ids) = table();
    let outer = Region::new();
    let outer_host = RegionHost::new(&outer, &descs);
    let mut ohost = RegionHost::new(&outer, &descs);
    let mut ocx = ohost.cx();
    let tea = line(&mut ocx, &ids, "tea", 1);
    let held = lines(&mut ocx, &ids, vec![tea]);
    let copy = {
        let inner = Region::new();
        let mut ihost = RegionHost::new(&inner, &descs);
        let mut icx = ihost.cx();
        let mut u = make_unique(&mut icx, held).unwrap();
        {
            let mut ls = u.as_mut();
            let mut l0 = ls.elem_mut(&mut icx, 0).unwrap();
            let rice = s(&mut icx, "rice");
            l0.set_field(&mut icx, line::SKU, Value::Obj(rice)).unwrap();
        }
        assert!(outer.contains(u.val()), "changed in place");
        let c = cart(&mut icx, &ids, 7, u.into_owned());
        assert!(inner.contains(c.val()));
        let copy = copy_out(c.val(), &outer_host, &[]).unwrap();
        drop(c);
        assert_eq!(inner.stats().live(), 0);
        copy
    };
    expect_only_in(&outer, copy, |v| {
        let ls = v.field(cart::LINES).unwrap().as_obj().unwrap();
        assert_eq!(read_lines(ls), [("rice".to_string(), 1)]);
    });
    assert_eq!(outer.stats().live(), 0);
}

/// A host borrows its region for any lifetime it is given, so a host over
/// the outer region whose lifetime is a shorter region's builds outer
/// objects that hold that region's values, with no update at all. They
/// are not kept either.
#[test]
fn copy_out_does_not_keep_an_object_built_by_a_shorter_borrow_of_its_region() {
    let (descs, ids) = table();
    let outer = Region::new();
    let outer_host = RegionHost::new(&outer, &descs);
    let copy = {
        let inner = Region::new();
        let mut ihost = RegionHost::new(&inner, &descs);
        let mut icx = ihost.cx();
        let local = s(&mut icx, "local");
        let mut short = RegionHost::new(&outer, &descs);
        let mut scx = short.cx();
        let b = s(&mut scx, "b");
        let p = pair(&mut scx, &ids, local, b);
        assert!(outer.contains(p.val()));
        assert!(inner.contains(p.val().field(0).unwrap().as_obj().unwrap()));
        let copy = copy_out(p.val(), &outer_host, &[]).unwrap();
        drop(p);
        assert_eq!(inner.stats().live(), 0);
        copy
    };
    expect_only_in(&outer, copy, |v| {
        assert_eq!(read_pair(v), ("local".to_string(), "b".to_string()));
    });
    assert_eq!(outer.stats().live(), 0);
}

/// A value whose every part already lives in the target region is kept
/// whole, by pointer, with no allocation; one whose parts are mixed is
/// copied along the paths to the parts that are not there, and the rest is
/// kept.
#[test]
fn copy_out_keeps_what_is_already_in_its_region_and_copies_only_the_paths_out() {
    let (descs, ids) = table();
    let outer = Region::new();
    let outer_host = RegionHost::new(&outer, &descs);
    let mut ohost = RegionHost::new(&outer, &descs);
    let mut ocx = ohost.cx();
    let ls: Vec<_> = ["a", "b", "c"]
        .iter()
        .map(|t| line(&mut ocx, &ids, t, 1))
        .collect();
    let ls = lines(&mut ocx, &ids, ls);
    let clean = cart(&mut ocx, &ids, 1, ls);
    let before = outer.stats().allocated;
    let kept = copy_out(clean.val(), &outer_host, &[]).unwrap();
    assert!(kept.val().ptr_eq(clean.val()));
    assert_eq!(outer.stats().allocated, before, "nothing allocated");
    assert_eq!(clean.val().count(), 2);
    drop(kept);

    let inner = Region::new();
    let mut ihost = RegionHost::new(&inner, &descs);
    let mut icx = ihost.cx();
    let mut u = make_unique(&mut icx, clean).unwrap();
    {
        let mut c = u.as_mut();
        let mut ls = c.field_mut(&mut icx, cart::LINES).unwrap();
        let mut l1 = ls.elem_mut(&mut icx, 1).unwrap();
        let local = s(&mut icx, "local");
        l1.set_field(&mut icx, line::SKU, Value::Obj(local))
            .unwrap();
    }
    let before = outer.stats().allocated;
    let mixed = copy_out(u.val(), &outer_host, &[]).unwrap();
    assert_eq!(
        outer.stats().allocated - before,
        4,
        "the cart, its list, line 1 and its new string"
    );
    let (old, new) = (u.val(), mixed.val());
    let old_ls = old.field(cart::LINES).unwrap().as_obj().unwrap();
    let new_ls = new.field(cart::LINES).unwrap().as_obj().unwrap();
    for i in [0, 2] {
        let (o, n) = (old_ls.list_get(i).unwrap(), new_ls.list_get(i).unwrap());
        assert!(
            o.as_obj().unwrap().ptr_eq(n.as_obj().unwrap()),
            "line {i} kept"
        );
    }
    assert!(reaches_only(&outer, mixed.val()));
    assert_eq!(
        read_lines(new_ls),
        [
            ("a".to_string(), 1),
            ("local".to_string(), 1),
            ("c".to_string(), 1)
        ]
    );
    drop((u, mixed));
    assert_eq!(inner.stats().live(), 0);
    assert_eq!(outer.stats().live(), 0);
}

/// Deciding what to keep is linear and needs no native stack: a chain of
/// outer records whose last one holds a record of a shorter region is
/// copied whole, and a chain wholly in the outer region is kept, each on a
/// thread with a small stack.
#[test]
fn deciding_what_to_keep_walks_a_deep_value_once_without_recursion() {
    let n = if cfg!(miri) { 300 } else { 200_000 };
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let (descs, ids) = table();
            let desc = &descs[ids.node];
            let outer = Region::new();
            let outer_host = RegionHost::new(&outer, &descs);
            let copy = {
                let inner = Region::new();
                let mut ihost = RegionHost::new(&inner, &descs);
                let mut icx = ihost.cx();
                let mut tail = NewObj::fields(&mut icx, desc).unwrap();
                tail.set_scalar(0, Scalar::Int(-1)).unwrap();
                tail.set_null(1).unwrap();
                let mut next = tail.finish().unwrap();
                let mut short = RegionHost::new(&outer, &descs);
                let mut scx = short.cx();
                for v in (0..n).rev() {
                    let mut r = NewObj::fields(&mut scx, desc).unwrap();
                    r.set_scalar(0, Scalar::Int(v)).unwrap();
                    r.set(1, next).unwrap();
                    next = r.finish().unwrap();
                }
                let before = outer.stats().allocated;
                let copy = copy_out(next.val(), &outer_host, &[]).unwrap();
                assert_eq!(outer.stats().allocated - before, n as u64 + 1);
                drop(next);
                assert_eq!(inner.stats().live(), 0);
                copy
            };
            let mut at = copy.val();
            for v in 0..n {
                assert!(outer.contains(at));
                assert!(matches!(at.field(0), Some(Item::Scalar(Scalar::Int(x))) if x == v));
                at = at.field(1).unwrap().as_obj().unwrap();
            }
            assert!(outer.contains(at), "the tail was copied out");
            assert!(matches!(at.field(0), Some(Item::Scalar(Scalar::Int(-1)))));
            drop(copy);
            assert_eq!(outer.stats().live(), 0);

            let mut ohost = RegionHost::new(&outer, &descs);
            let clean = chain(&mut ohost.cx(), &ids, n as usize).unwrap();
            let before = outer.stats().allocated;
            let kept = copy_out(clean.val(), &outer_host, &[]).unwrap();
            assert!(kept.val().ptr_eq(clean.val()));
            assert_eq!(outer.stats().allocated, before);
            drop((kept, clean));
            assert_eq!(outer.stats().live(), 0);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A resource with a name, read through its handle.
struct Named(&'static str);

impl Resource for Named {
    fn close(self: Box<Self>) {}
}

/// An id names a resource of one region only: another region's table
/// refuses it, even when it holds a resource of the same type in the same
/// slot. Code that holds a handle object reaches the resource in the
/// object's own region, whichever region it runs in (a native of a message
/// turn holding a socket of its connection region).
#[test]
fn a_handle_is_reached_in_its_own_region_and_an_id_of_another_is_refused() {
    let (descs, ids) = table();
    let conn = Region::new();
    let conn_host = RegionHost::new(&conn, &descs);
    let socket =
        handle::new_object(&conn_host, &descs[ids.stream], Box::new(Named("socket"))).unwrap();
    let conn_id = handle::id_of(socket.val()).unwrap();
    {
        let turn = Region::new();
        let turn_host = RegionHost::new(&turn, &descs);
        let file =
            handle::new_object(&turn_host, &descs[ids.stream], Box::new(Named("file"))).unwrap();
        let turn_id = handle::id_of(file.val()).unwrap();
        assert_eq!(
            conn_id.slot(),
            turn_id.slot(),
            "the same slot of two tables"
        );
        assert_ne!(conn_id, turn_id);

        // By id: each table refuses the other's.
        assert!(!turn.is_open(conn_id) && !conn.is_open(turn_id));
        assert_eq!(turn.with_resource::<Named, _>(conn_id, |n| n.0), None);
        assert!(
            !turn.close(conn_id),
            "the turn's own resource is not closed"
        );
        assert!(turn.is_open(turn_id));
        assert_eq!(
            turn.with_resource::<Named, _>(turn_id, |n| n.0),
            Some("file")
        );

        // By object: each reaches its own region's resource.
        assert_eq!(
            handle::with_resource::<Named, _>(socket.val(), |n| n.0),
            Some("socket")
        );
        assert_eq!(
            handle::with_resource::<Named, _>(file.val(), |n| n.0),
            Some("file")
        );
        assert_eq!(
            handle::with_resource::<Probe, _>(socket.val(), |_| ()),
            None,
            "not a `Probe`"
        );
        assert!(handle::is_open(socket.val()));
        let str_ = {
            let mut h = RegionHost::new(&turn, &descs);
            s(&mut h.cx(), "not a handle")
        };
        assert_eq!(handle::id_of(str_.val()), None);
        assert!(!handle::close(str_.val()));
        drop(str_);

        // Closing through the object closes it in its own region.
        assert!(handle::close(file.val()));
        assert!(!handle::is_open(file.val()) && !turn.is_open(turn_id));
        assert!(!handle::close(file.val()), "closed once");
        assert_eq!(handle::with_resource::<Named, _>(file.val(), |n| n.0), None);
        assert!(
            conn.is_open(conn_id),
            "the connection's resource is untouched"
        );
        drop(file);
        assert_eq!(turn.open_handles(), 0);
    }
    assert!(handle::close(socket.val()));
    assert!(!conn.is_open(conn_id));
    drop(socket);
    assert_eq!(conn.stats().live(), 0);
}

/// `Region::alloc` refuses a size it cannot allocate, with a panic, in
/// every build: a size near `usize::MAX` must not wrap to a small block.
#[test]
fn an_impossible_size_is_refused_before_anything_is_allocated() {
    let (descs, _) = table();
    let region = Region::new();
    let desc = &descs[DescId::BYTES];
    for size in [
        usize::MAX & !7,
        (usize::MAX - 31) & !7,
        (usize::MAX - 16) & !7,
        isize::MAX as usize + 1,
        (isize::MAX as usize) & !7,
        ryo_rt::region::MAX_OBJECT_SIZE + 8,
    ] {
        let r = quiet(|| region.alloc(desc, size));
        let message = r.expect_err("refused");
        let message = message
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_default();
        assert!(
            message.contains("not a valid object size"),
            "{size}: {message}"
        );
    }
    assert_eq!(region.stats().allocated, 0);
    assert_eq!(region.stats().large, 0);
}

/// A copy that fails partway gives back everything it made: copies already
/// placed in a parent made only for this call, counts taken of kept
/// objects, and the parents themselves, at every depth of the walk. Here
/// an outer-region `Outer { x, i: Inner { a, h }, y }` built by a shorter
/// borrow holds a string and an `Inner` of the shorter region; the walk
/// copies the root (for `x`) and the `Inner`, keeps `a` (an outer string)
/// in the `Inner`'s copy, then meets `h`, a handle of the shorter region,
/// which cannot be copied.
#[test]
fn a_copy_that_fails_partway_gives_back_what_it_made() {
    use ryo_rt::desc::{DescBuilder, FieldDecl, Kind, TyRef};

    let mut b = DescBuilder::new();
    let stream = b.add(
        "stream<str>",
        Kind::Stream {
            item: TyRef::of(DescId::STR),
        },
    );
    let inner_t = b.add(
        "Inner",
        Kind::Record {
            fields: vec![
                FieldDecl::new("a", TyRef::of(DescId::STR)),
                FieldDecl::new("h", TyRef::of(stream)),
            ]
            .into(),
            row_of: None,
        },
    );
    let outer_t = b.add(
        "Outer",
        Kind::Record {
            fields: vec![
                FieldDecl::new("x", TyRef::of(DescId::STR)),
                FieldDecl::new("i", TyRef::of(inner_t)),
                FieldDecl::new("y", TyRef::of(DescId::STR)),
            ]
            .into(),
            row_of: None,
        },
    );
    let descs = b.build().unwrap();
    let closed = Rc::new(RefCell::new(Vec::new()));

    let outer = Region::new();
    let outer_host = RegionHost::new(&outer, &descs);
    let mut ohost = RegionHost::new(&outer, &descs);
    let clean = s(&mut ohost.cx(), "clean");
    {
        let inner = Region::new();
        let ihost = RegionHost::new(&inner, &descs);
        let mut ihost_mut = RegionHost::new(&inner, &descs);
        let mut icx = ihost_mut.cx();
        let x = s(&mut icx, "x");
        let h = handle::new_object(&ihost, &descs[stream], probe("h", &closed)).unwrap();
        let mut r = NewObj::fields(&mut icx, &descs[inner_t]).unwrap();
        r.set(0, clean.clone()).unwrap();
        r.set(1, h).unwrap();
        let i = r.finish().unwrap();
        // The root, in the outer region, by a borrow as short as `inner`.
        let mut short = RegionHost::new(&outer, &descs);
        let mut scx = short.cx();
        let mut r = NewObj::fields(&mut scx, &descs[outer_t]).unwrap();
        r.set(0, x).unwrap();
        r.set(1, i).unwrap();
        r.set(2, clean.clone()).unwrap();
        let root = r.finish().unwrap();
        assert!(outer.contains(root.val()));

        let (outer_live, inner_live) = (outer.stats().live(), inner.stats().live());
        let clean_count = clean.val().count();
        let r = copy_out(root.val(), &outer_host, &[]);
        assert!(matches!(r, Err(CopyError::Handle(_))), "{:?}", r.err());
        assert_eq!(
            outer.stats().live(),
            outer_live,
            "the copies made are freed"
        );
        assert_eq!(inner.stats().live(), inner_live);
        assert_eq!(clean.val().count(), clean_count, "kept counts given back");
        assert!(closed.borrow().is_empty(), "the handle is not closed");

        drop(root);
        assert_eq!(inner.stats().live(), 0);
        assert_eq!(
            *closed.borrow(),
            ["close h"],
            "closed once, by its last count"
        );
    }
    assert_eq!(clean.val().count(), 1);
    drop(clean);
    assert_eq!(outer.stats().live(), 0);
}
