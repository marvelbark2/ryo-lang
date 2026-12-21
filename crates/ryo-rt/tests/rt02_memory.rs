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
use ryo_rt::abi::{NativeCx, NewObj, Owned};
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
    assert_eq!(a.to_bits() as u32, b.to_bits() as u32, "the slot is reused");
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
