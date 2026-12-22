//! Maps whose values are handles or hold them: as they are, nullable, inside
//! a record and inside a map. By its kind of thing such a map is a handle
//! (§6.1(1)), and its body is a map's: it is no handle object, each resource
//! in it is closed once, when its last holder goes, and it neither leaves its
//! region nor is frozen.

mod coll_support;

use std::cell::RefCell;

use coll_support::*;
use ryo_rt::abi::{Item, NativeCx, NewObj, Owned, Value};
use ryo_rt::cmp::{self, testing::TestBodies};
use ryo_rt::coll::testing::check_map;
use ryo_rt::coll::{MAP_HOOKS, MapBuilder, MapMut, MapRef, map_from_entries};
use ryo_rt::desc::{
    DescBuilder, DescError, DescId, DescTable, FieldDecl, HooksRefused, Kind, OpaqueClass,
    OwnerBodies, OwnerHooks, Thing, TyRef,
};
use ryo_rt::handle::{HandleError, Resource, id_of, is_handle_desc, is_open, new_object};
use ryo_rt::rc::{CopyError, copy_out, make_unique};
use ryo_rt::region::{FrozenHeap, Region, RegionHost};

thread_local! {
    /// The numbers of the resources closed, in that order.
    static CLOSED: RefCell<Vec<i64>> = const { RefCell::new(Vec::new()) };
}

/// A resource with a number, to see when it is closed and how often.
struct Numbered(i64);

impl Resource for Numbered {
    fn close(self: Box<Self>) {
        CLOSED.with_borrow_mut(|c| c.push(self.0));
    }
}

/// The resources closed since the last call, in the order of their numbers.
fn closed() -> Vec<i64> {
    let mut all = CLOSED.take();
    all.sort_unstable();
    all
}

struct Table {
    descs: DescTable,
    socket: DescId,
    stream: DescId,
    /// `Room { name: str, socket: Socket? }`
    room: DescId,
    /// `map<int, Socket>`
    sockets: DescId,
    /// `map<int, Socket?>`
    maybe_sockets: DescId,
    /// `map<int, Room>`
    rooms: DescId,
    /// `map<int, map<int, Socket?>>`
    nested: DescId,
    /// `map<str, Socket>`
    by_name: DescId,
    /// `map<int, Socket>`, whose descriptor has no hooks.
    bare: DescId,
    /// `Server { sockets: map<int, Socket> }`
    server: DescId,
}

impl Table {
    /// The maps from `int`, one for each way to hold a handle.
    fn maps(&self) -> [DescId; 4] {
        [self.sockets, self.maybe_sockets, self.rooms, self.nested]
    }
}

fn table() -> Table {
    let mut b = Build::new();
    let class = OpaqueClass::Handle;
    let socket = b.b.add("Socket", Kind::Opaque { class });
    let stream = b.b.add("stream<str>", Kind::Stream { item: STR });
    let room = b.b.add(
        "Room",
        Kind::Record {
            fields: [
                FieldDecl::new("name", STR),
                FieldDecl::new("socket", TyRef::nullable(socket)),
            ]
            .into(),
            row_of: None,
        },
    );
    let (key, value) = (INT, TyRef::of(socket));
    let bare = b.b.add("a bare map", Kind::Map { key, value });
    let maybe_sockets = b.map(INT, TyRef::nullable(socket));
    let sockets = b.map(INT, value);
    let server = b.b.add(
        "Server",
        Kind::Record {
            fields: [FieldDecl::new("sockets", TyRef::of(sockets))].into(),
            row_of: None,
        },
    );
    Table {
        socket,
        stream,
        room,
        server,
        sockets,
        maybe_sockets,
        rooms: b.map(INT, TyRef::of(room)),
        nested: b.map(INT, TyRef::of(maybe_sockets)),
        by_name: b.map(STR, value),
        bare,
        descs: b.b.build().unwrap(),
    }
}

/// A handle object with the resource `n`, in the region of `host`.
fn socket<'r>(host: &RegionHost<'r>, t: &'r Table, n: i64) -> Owned<'r> {
    new_object(host, &t.descs[t.socket], Box::new(Numbered(n))).unwrap()
}

/// A value of the map type `ty` that holds the resource `n` and no other.
fn holder<'r>(
    cx: &mut NativeCx<'_, 'r>,
    host: &RegionHost<'r>,
    t: &'r Table,
    ty: DescId,
    n: i64,
) -> Value<'r> {
    let socket = socket(host, t, n);
    Value::Obj(if ty == t.rooms {
        let name = text(cx, "room");
        let mut r = NewObj::fields(cx, &t.descs[t.room]).unwrap();
        r.set(0, name).unwrap();
        r.set(1, socket).unwrap();
        r.finish().unwrap()
    } else if ty == t.nested {
        let entries = [(int(0), Value::Obj(socket)), (int(-1), Value::Null)];
        map_from_entries(cx, &t.descs[t.maybe_sockets], entries).unwrap()
    } else {
        socket
    })
}

/// A map of `ty` from `0..n` to holders of the resources of these numbers.
fn filled<'r>(
    cx: &mut NativeCx<'_, 'r>,
    host: &RegionHost<'r>,
    t: &'r Table,
    ty: DescId,
    n: i64,
) -> Owned<'r> {
    let mut b = MapBuilder::new(cx, &t.descs[ty]).unwrap();
    for i in (0..n).rev() {
        let v = holder(cx, host, t, ty, i);
        b.push(cx, int(i), v).unwrap();
    }
    let m = b.finish();
    check_map(m.val()).unwrap();
    m
}

fn key(i: i64) -> Item<'static> {
    Item::Scalar(ryo_rt::layout::Scalar::Int(i))
}

/// Sizes in both forms of the block.
const SIZES: [i64; 3] = [2, 32, if cfg!(miri) { 33 } else { 200 }];

/// What reads a handle object's id out of an object must not take a map for
/// one: with hooks or without them.
#[test]
fn a_map_of_handles_is_no_handle_object() {
    let t = table();
    let region = Region::new();
    let host = RegionHost::new(&region, &t.descs);
    for id in t.maps().into_iter().chain([t.by_name, t.bare]) {
        let desc = &t.descs[id];
        assert_eq!(desc.thing(), Thing::Handle);
        assert!(!is_handle_desc(desc), "{}", desc.name());
        let made = new_object(&host, desc, Box::new(Numbered(0)));
        assert_eq!(made.unwrap_err(), HandleError::NotAHandle);
    }
    let stats = region.stats();
    assert_eq!((stats.live(), stats.handles), (0, 0));
    for id in [t.socket, t.stream] {
        assert!(is_handle_desc(&t.descs[id]));
        let h = new_object(&host, &t.descs[id], Box::new(Numbered(1))).unwrap();
        assert!(is_open(h.val()));
        drop(h);
        assert_eq!(closed(), [1]);
    }
}

/// A table takes the hooks of maps for a map of handles, and none for a
/// handle: a type has hooks or its objects are handle objects, never both.
#[test]
fn hooks_are_for_maps_of_handles_and_not_for_handles() {
    let build = |kind: fn(DescId) -> Kind| {
        let mut b = DescBuilder::new();
        let class = OpaqueClass::Handle;
        let socket = b.add("Socket", Kind::Opaque { class });
        let id = b.add("the type", kind(socket));
        b.set_hooks(id, &MAP_HOOKS).unwrap();
        match b.build() {
            Ok(_) => None,
            Err(DescError::HooksNotAllowed { id: at, why }) if at == id => Some(why),
            Err(e) => panic!("{e}"),
        }
    };
    let map = |socket| Kind::Map {
        key: STR,
        value: TyRef::of(socket),
    };
    assert_eq!(build(map), None);
    let list = |socket| Kind::List {
        elem: TyRef::of(socket),
    };
    assert_eq!(build(list), Some(HooksRefused::NotOwned));
    let stream = |_| Kind::Stream { item: STR };
    assert_eq!(build(stream), Some(HooksRefused::Handle));
    let handle = |_| Kind::Opaque {
        class: OpaqueClass::Handle,
    };
    assert_eq!(build(handle), Some(HooksRefused::Handle));

    // Every other type whose body is its owner's takes hooks.
    static SLOTS: OwnerHooks = OwnerHooks::slots();
    let data = OpaqueClass::Data {
        encodable: true,
        constant_time: false,
    };
    let class = OpaqueClass::Function;
    let mut b = DescBuilder::new();
    let ids = [
        DescId::JSON,
        DescId::HTML,
        b.add("query<str>", Kind::Query { row: STR }),
        b.add("Duty", Kind::Opaque { class: data }),
        b.add("Task", Kind::Opaque { class }),
    ];
    for id in ids {
        b.set_hooks(id, &SLOTS).unwrap();
    }
    let descs = b.build().unwrap();
    for id in ids {
        assert!(!is_handle_desc(&descs[id]), "{}", descs[id].name());
    }
}

/// Each resource is closed once, and not before the last map, copy of one or
/// variable that holds it lets go of it.
#[test]
fn a_handle_in_a_map_is_closed_with_its_last_holder() {
    let t = table();
    let none: [i64; 0] = [];
    for ty in t.maps() {
        for n in SIZES {
            if cfg!(miri) && n > 2 && ty != t.maybe_sockets {
                continue;
            }
            let region = Region::new();
            let handles = RegionHost::new(&region, &t.descs);
            let mut host = RegionHost::new(&region, &t.descs);
            let mut cx = host.cx();
            let mut m = filled(&mut cx, &handles, &t, ty, n);
            assert_eq!(region.stats().handles, n as usize);
            assert!(id_of(m.val()).is_none(), "a map has no resource");

            // One level is copied, and both hold what is below.
            let copy = make_unique(&mut cx, m.clone()).unwrap();
            assert!(!copy.val().ptr_eq(m.val()));
            check_map(copy.val()).unwrap();
            drop(copy);
            assert_eq!(closed(), none);

            // A value replaced in a map that is shared, then in one that is
            // not.
            let before = m.clone();
            let mut var = MapMut::of(&cx, &mut m).unwrap();
            let new = holder(&mut cx, &handles, &t, ty, n);
            let old = var.insert(&mut cx, int(0), new).unwrap();
            drop(old);
            assert_eq!(closed(), none, "the map from before holds it");
            drop(before);
            assert_eq!(closed(), [0]);
            let new = holder(&mut cx, &handles, &t, ty, n + 1);
            let old = var.insert(&mut cx, int(0), new).unwrap();
            assert_eq!(closed(), none, "the value replaced is still held");
            drop(old);
            assert_eq!(closed(), [n]);

            // One removed, and one that is not there.
            let old = var.remove(&mut cx, key(1)).unwrap();
            assert_eq!(closed(), none);
            drop(old);
            assert_eq!(closed(), [1]);
            assert!(var.remove(&mut cx, key(1)).unwrap().is_none());
            check_map(var.read().val()).unwrap();

            // The rest, which a copy holds too, and then nobody.
            let rest: Vec<_> = (2..n).chain([n + 1]).collect();
            let kept = make_unique(&mut cx, m.clone()).unwrap();
            let mut var = MapMut::of(&cx, &mut m).unwrap();
            var.clear(&mut cx).unwrap();
            assert_eq!(closed(), none, "the copy holds them");
            drop(kept);
            assert_eq!(closed(), rest);
            drop(m);
            assert_eq!(region.stats().live(), 0);

            // Cleared and released with nobody else to hold them.
            let mut m = filled(&mut cx, &handles, &t, ty, n);
            MapMut::of(&cx, &mut m).unwrap().clear(&mut cx).unwrap();
            assert!(closed().into_iter().eq(0..n));
            drop(m);
            drop(filled(&mut cx, &handles, &t, ty, n));
            assert!(closed().into_iter().eq(0..n));
            assert_eq!(region.stats().live(), 0);
        }
    }
}

/// The end of a region closes what is still open in it, once each, though
/// no map was released.
#[test]
fn a_region_that_ends_closes_the_handles_of_its_maps() {
    let t = table();
    let none: [i64; 0] = [];
    for ty in t.maps() {
        let region = Region::new();
        {
            let handles = RegionHost::new(&region, &t.descs);
            let mut host = RegionHost::new(&region, &t.descs);
            std::mem::forget(filled(&mut host.cx(), &handles, &t, ty, 33));
        }
        assert_eq!(closed(), none);
        drop(region);
        assert!(closed().into_iter().eq(0..33));
    }
}

/// A handle stays where it is (§6.1(2)): a map that holds one is kept as
/// it is within it, and is refused for another region and for the frozen
/// values with the handle's own error. A refusal leaves nothing behind and the
/// source as it was.
#[test]
fn a_map_of_handles_stays_in_its_region() {
    let t = table();
    let none: [i64; 0] = [];
    for ty in t.maps() {
        for n in SIZES {
            if cfg!(miri) && n > 2 && ty != t.maybe_sockets {
                continue;
            }
            let (region, other) = (Region::new(), Region::new());
            let handles = RegionHost::new(&region, &t.descs);
            let elsewhere = RegionHost::new(&other, &t.descs);
            let mut host = RegionHost::new(&region, &t.descs);
            let mut cx = host.cx();
            let m = filled(&mut cx, &handles, &t, ty, n);
            let live = region.stats().live();

            let refused = CopyError::Handle("Socket".into());
            assert_eq!(copy_out(m.val(), &elsewhere, &[]).unwrap_err(), refused);
            assert_eq!(other.stats().live(), 0, "part of a copy is left");
            let heap = FrozenHeap::new(&t.descs);
            assert_eq!(heap.freeze(m.val()).unwrap_err(), refused);

            let kept = copy_out(m.val(), &handles, &[]).unwrap();
            assert!(kept.val().ptr_eq(m.val()), "nothing to copy");
            drop(kept);

            assert_eq!(region.stats().live(), live);
            assert_eq!(region.stats().handles, n as usize);
            check_map(m.val()).unwrap();
            for (i, (k, v)) in MapRef::of(m.val()).unwrap().iter().enumerate() {
                assert_eq!(show(k), i.to_string());
                if ty == t.sockets || ty == t.maybe_sockets {
                    assert!(is_open(v.as_obj().unwrap()));
                }
            }
            assert_eq!(closed(), none);
            drop(m);
            assert!(closed().into_iter().eq(0..n));
            assert_eq!(region.stats().live(), 0);
        }
    }
}

/// The same for a map that a record holds: the record is refused for what is
/// in the map, and the last record or variable that holds the map closes it.
#[test]
fn a_record_holds_a_map_of_handles() {
    let t = table();
    let none: [i64; 0] = [];
    let (region, other) = (Region::new(), Region::new());
    let handles = RegionHost::new(&region, &t.descs);
    let elsewhere = RegionHost::new(&other, &t.descs);
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let mut m = filled(&mut cx, &handles, &t, t.sockets, 3);
    let mut r = NewObj::fields(&mut cx, &t.descs[t.server]).unwrap();
    r.set(0, m.clone()).unwrap();
    let r = r.finish().unwrap();

    let refused = CopyError::Handle("Socket".into());
    assert_eq!(copy_out(r.val(), &elsewhere, &[]).unwrap_err(), refused);
    assert_eq!(other.stats().live(), 0, "part of a copy is left");
    let heap = FrozenHeap::new(&t.descs);
    assert_eq!(heap.freeze(r.val()).unwrap_err(), refused);
    let kept = copy_out(r.val(), &handles, &[]).unwrap();
    assert!(kept.val().ptr_eq(r.val()));
    drop(kept);

    // A copy of the record holds the same map; the variable has its own.
    let copy = make_unique(&mut cx, r.clone()).unwrap();
    let old = MapMut::of(&cx, &mut m).unwrap().remove(&mut cx, key(0));
    drop(old.unwrap());
    drop(r);
    assert_eq!(closed(), none, "the copy of the record holds them all");
    drop(copy);
    assert_eq!(closed(), [0]);
    drop(m);
    assert_eq!(closed(), [1, 2]);
    assert_eq!(region.stats().live(), 0);
}

/// A map within the target region is kept only if all in it lives as long: a
/// key of a region that ends sooner is copied, and the handle beside it is
/// held by both maps.
#[test]
fn a_key_of_a_shorter_lived_region_is_copied_beside_a_handle() {
    let t = table();
    let none: [i64; 0] = [];
    let outer = Region::new();
    let handles = RegionHost::new(&outer, &t.descs);
    let copy = {
        let inner = Region::new();
        let mut short = RegionHost::new(&inner, &t.descs);
        let mut host = RegionHost::new(&outer, &t.descs);
        let k = text(&mut short.cx(), "local");
        let mut cx = host.cx();
        let v = socket(&handles, &t, 1);
        let desc = &t.descs[t.by_name];
        let m = map_from_entries(&mut cx, desc, [(Value::Obj(k), Value::Obj(v))]).unwrap();
        let copy = copy_out(m.val(), &handles, &[]).unwrap();
        assert!(!copy.val().ptr_eq(m.val()));
        drop(m);
        copy
    };
    assert_eq!(closed(), none);
    check_map(copy.val()).unwrap();
    let (k, v) = MapRef::of(copy.val()).unwrap().iter().next().unwrap();
    let k = k.as_obj().unwrap();
    assert!(outer.contains(k), "the key's region has ended");
    assert_eq!(k.str(), Some("local"));
    assert!(is_open(v.as_obj().unwrap()));
    drop(copy);
    assert_eq!(closed(), [1]);
    assert_eq!(outer.stats().live(), 0);
}

/// Such a map is no data (§6.1): it has no equality, no order and no hash,
/// not even with itself.
#[test]
fn maps_of_handles_are_not_compared() {
    let t = table();
    let region = Region::new();
    let handles = RegionHost::new(&region, &t.descs);
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    for ty in t.maps() {
        let m = filled(&mut cx, &handles, &t, ty, 2);
        let item = Item::Obj(m.val());
        assert!(cmp::eq(&OwnerBodies, item, item).is_err());
        assert!(cmp::cmp(&OwnerBodies, item, item).is_err());
        let mut h = std::hash::DefaultHasher::new();
        assert!(cmp::hash(&OwnerBodies, item, &mut h).is_err());
        drop(m);
        assert_eq!(closed(), [0, 1]);
    }
}

/// A map type that has no hooks: what its objects hold is not known here, so
/// one is freed with its region and never before, and is not copied. It is
/// refused as what it is, a body of its owner's, and not as a handle.
#[test]
fn a_map_of_handles_without_hooks_is_left_alone() {
    let t = table();
    let none: [i64; 0] = [];
    let (region, other) = (Region::new(), Region::new());
    let handles = RegionHost::new(&region, &t.descs);
    let elsewhere = RegionHost::new(&other, &t.descs);
    let mut host = RegionHost::new(&region, &t.descs);
    {
        let mut cx = host.cx();
        let mut bodies = TestBodies::new();
        let entries = vec![(int(0), Value::Obj(socket(&handles, &t, 7)))];
        let desc = &t.descs[t.bare];
        let m = bodies.map(&mut cx, desc, entries).unwrap();
        let refused = CopyError::Owner(desc.name().into());
        assert_eq!(copy_out(m.val(), &elsewhere, &[]).unwrap_err(), refused);
        let heap = FrozenHeap::new(&t.descs);
        assert_eq!(heap.freeze(m.val()).unwrap_err(), refused);
        assert_eq!(make_unique(&mut cx, m.clone()).unwrap_err(), refused);
        assert_eq!(region.stats().live(), 2);
        drop(m);
        assert_eq!(region.stats().live(), 2, "the map waits for its region");
        assert_eq!(closed(), none);
        // The stand-in holds the entries, and lets go of them.
        drop(bodies);
        assert_eq!(closed(), [7]);
        assert_eq!(region.stats().live(), 1);
    }
    assert_eq!(other.stats().live(), 0);
}
