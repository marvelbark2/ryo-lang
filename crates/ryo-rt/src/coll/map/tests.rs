//! The tree by itself, against a sorted set; what a block has room for; and
//! the hooks against the memory that a map was given, for every way to store
//! a key and a value. The rest of a map is tested through its functions, in
//! `tests/coll_maps.rs` and its neighbours.

use core::ptr::NonNull;
use std::collections::HashMap;
use std::convert::Infallible;

use proptest::prelude::*;
use proptest::test_runner::Config;

use super::body::SMALL_MAX;
use super::tree::{Meta, Node, Path, Tree, TreeRef, nodes};
use super::*;
use crate::abi::{Channel, Host, NewObj, Status};
use crate::desc::{DescBuilder, DescId, DescTable, IdKey, Kind, TyRef};
use crate::layout::{
    Date, Decimal, Duration, HEADER_SIZE, MAX_LEN, ObjHeader, Scalar, Time, Uuid, Word,
};
use crate::rc::owner;
use crate::region::{Region, RegionHost};

/// A tree of numbered keys, which the test keeps: `keys[id]` is the key of
/// the entry `id`.
struct Bed {
    meta: Meta,
    nodes: Vec<Node>,
    keys: Vec<u32>,
    /// How much of a key its image tells: `key / coarse`.
    coarse: u32,
}

impl Bed {
    fn new(cap: usize, coarse: u32) -> Bed {
        // SAFETY: a node is numbers alone, for which zero is a value.
        let empty: Node = unsafe { core::mem::zeroed() };
        Bed {
            meta: Meta::default(),
            nodes: vec![empty; nodes(cap)],
            keys: Vec::new(),
            coarse,
        }
    }

    fn read(&self) -> TreeRef<'_> {
        TreeRef {
            meta: &self.meta,
            nodes: &self.nodes,
        }
    }

    fn change(&mut self) -> Tree<'_> {
        Tree {
            meta: &mut self.meta,
            nodes: &mut self.nodes,
        }
    }

    fn image(&self, key: u32) -> u64 {
        u64::from(key / self.coarse)
    }

    fn path(&self, key: u32) -> Path {
        let order = |id: u32| Ok::<_, Infallible>(key.cmp(&self.keys[id as usize]));
        let Ok(path) = self.read().descend(self.image(key), order);
        path
    }

    fn insert(&mut self, key: u32) {
        let path = self.path(key);
        assert!(!path.found);
        assert!(self.read().has_room());
        let (image, id) = (self.image(key), self.keys.len() as u32);
        self.change().insert(&path, image, id);
        self.keys.push(key);
    }

    fn remove(&mut self, key: u32) {
        let path = self.path(key);
        assert!(path.found);
        let id = self.keys.iter().position(|&k| k == key).unwrap();
        let last = self.keys.len() - 1;
        if id != last {
            let moved = self.path(self.keys[last]);
            self.change().renumber(&moved, id as u32);
        }
        self.change().remove(&path);
        self.keys.swap_remove(id);
    }

    /// The tree's own rules, and its keys in order.
    fn sorted(&self) -> Vec<u32> {
        self.read().check(self.keys.len()).unwrap();
        self.read()
            .walk()
            .map(|(image, id)| {
                let key = self.keys[id as usize];
                assert_eq!(image, self.image(key));
                key
            })
            .collect()
    }
}

/// A packed tree of every number of entries that a capacity allows leaves
/// room for one more insertion: a map never packs a tree twice for one.
#[test]
#[cfg_attr(miri, ignore = "slow, and no unsafe code runs")]
fn a_packed_tree_has_room() {
    // Packed by hand for every small capacity, and by the same arithmetic
    // for the largest.
    for cap in SMALL_MAX + 1..700 {
        let mut t = Bed::new(cap, 1);
        t.keys = (0..cap as u32 - 1).collect();
        let entries: Vec<_> = t.keys.iter().map(|&k| (u64::from(k), k)).collect();
        t.change().pack(entries.into_iter());
        assert!(t.read().has_room(), "capacity {cap}");
        assert_eq!(t.sorted().len(), cap - 1);
    }
    let mut cap = SMALL_MAX + 1;
    while cap <= i32::MAX as usize {
        let (mut level, mut packed, mut height) = (cap - 1, 0, 0);
        while level > 1 || height == 0 {
            level = level.div_ceil(12);
            packed += level;
            height += 1;
        }
        assert!(packed + height < nodes(cap), "capacity {cap}");
        assert!(height <= 9);
        cap += cap / 7 + 1;
    }
}

/// Keys that ascend fill every leaf.
#[test]
#[cfg_attr(miri, ignore = "slow, and no unsafe code runs")]
fn ascending_keys_fill_the_leaves() {
    let n = 900;
    let mut t = Bed::new(n as usize, 1);
    for key in 0..n {
        t.insert(key);
    }
    assert!(t.sorted().iter().copied().eq(0..n));
    // 60 leaves of 15, and 4 + 1 above.
    assert_eq!(t.read().in_use(), 65);
}

/// A tree of full nodes only, and a key that falls into its first leaf: the
/// insertion splits a node on each level and adds a root. That is what
/// `has_room` asks for, neither one node fewer nor one more.
#[test]
#[cfg_attr(miri, ignore = "slow, and no unsafe code runs")]
fn an_insertion_that_splits_every_level_has_room() {
    // Leaves of 15 entries under inner nodes of 15 children.
    for (leaves, in_use, levels) in [(1, 1, 1), (15, 16, 2), (225, 241, 3)] {
        for spare in 0..levels + 3 {
            let mut t = Bed::new(4_000, 1);
            for key in 1..=leaves * 15 {
                t.insert(key);
            }
            assert_eq!(t.read().in_use(), in_use);
            t.nodes.truncate(in_use + spare);
            assert_eq!(
                t.read().has_room(),
                spare > levels,
                "{levels} levels, {spare}"
            );
            if spare > levels {
                t.insert(0);
                assert_eq!(t.read().in_use(), in_use + levels + 1);
                assert!(t.sorted().into_iter().eq(0..=leaves * 15));
            }
        }
    }
}

/// Cursors that no iteration gave: an entry of the tree or none, never a
/// panic, whatever they say.
#[test]
#[cfg_attr(miri, ignore = "slow, and no unsafe code runs")]
fn a_made_up_position_is_checked() {
    let n = 100;
    let mut t = Bed::new(n as usize, 1);
    for key in 0..n {
        t.insert(key * 7 % n);
    }
    let words = [
        0,
        1,
        2,
        14,
        15,
        16,
        nodes(n as usize) as u64,
        nodes(n as usize) as u64 + 1,
        u64::from(u32::MAX),
        1 << 32,
        (1 << 32) + 1,
        u64::MAX,
    ];
    for a in words {
        for b in words {
            let mut at = [a, b];
            if let Some(id) = t.read().step(&mut at) {
                assert!((id as usize) < t.keys.len());
            }
        }
    }
    let mut at = [0, 0];
    let mut steps = 0;
    while t.read().step(&mut at).is_some() {
        steps += 1;
    }
    assert_eq!(steps, n);
    assert!(t.read().step(&mut at).is_none(), "the end stays the end");
}

proptest! {
    #![proptest_config(Config {
        cases: 200,
        failure_persistence: None,
        ..Config::default()
    })]

    /// Insertions and removals in any order, with images that tell keys
    /// apart and images that seldom do.
    #[test]
    #[cfg_attr(miri, ignore = "slow, and no unsafe code runs")]
    fn a_tree_is_a_sorted_set(
        coarse in prop::sample::select(vec![1_u32, 40, 1000]),
        ops in prop::collection::vec((0_u32..1000, 0_u8..5), 1..1200),
        // Whether removals prevail in the second half.
        drain in any::<bool>(),
    ) {
        // Room for the sparsest tree that these can leave.
        let mut t = Bed::new(20_000, coarse);
        let mut model = std::collections::BTreeSet::new();
        for (i, &(key, kind)) in ops.iter().enumerate() {
            let remove = kind < if drain && i > ops.len() / 2 { 4 } else { 1 };
            if remove {
                // The nearest key that is there.
                let Some(&key) = model.range(key..).next().or(model.last()) else { continue };
                model.remove(&key);
                t.remove(key);
            } else if model.insert(key) {
                t.insert(key);
            } else {
                prop_assert!(t.path(key).found);
            }
            if i % 16 == 0 {
                prop_assert!(t.sorted().into_iter().eq(model.iter().copied()));
            }
        }
        prop_assert!(t.sorted().into_iter().eq(model.iter().copied()));
        for key in model {
            t.remove(key);
        }
        prop_assert!(t.sorted().is_empty());
        prop_assert_eq!(t.read().in_use(), 0);
    }
}

/// A host that remembers the size of every object it gave.
struct Remembers<'r> {
    host: RegionHost<'r>,
    sizes: HashMap<NonNull<ObjHeader>, usize>,
}

// SAFETY: every method is that of the region's host.
unsafe impl<'r> Host<'r> for Remembers<'r> {
    fn descs(&self) -> &'r DescTable {
        self.host.descs()
    }

    fn alloc(&mut self, desc: &'r TypeDesc, size: usize) -> NonNull<ObjHeader> {
        let obj = Host::alloc(&mut self.host, desc, size);
        self.sizes.insert(obj, size);
        obj
    }

    unsafe fn call(
        &mut self,
        function: Val<'_>,
        args: &[Word],
        out: &mut [Word],
        channel: &mut Channel<'r>,
    ) -> Status {
        // SAFETY: the caller's obligation, passed on.
        unsafe { self.host.call(function, args, out, channel) }
    }
}

/// A type of each way to store a part.
fn part_types(b: &mut DescBuilder) -> Vec<DescId> {
    let cases = |n: usize| -> Box<[Box<str>]> { (0..n).map(|i| format!("c{i}").into()).collect() };
    let generated = Kind::Id {
        table: "things".into(),
        key: IdKey::Generated,
    };
    let declared = Kind::Id {
        table: "names".into(),
        key: IdKey::Declared(DescId::STR),
    };
    vec![
        DescId::BOOL,
        DescId::INT,
        DescId::FLOAT,
        DescId::TIME,
        DescId::DATE,
        DescId::DURATION,
        DescId::DECIMAL,
        DescId::STR,
        b.add("Narrow", Kind::PlainEnum { cases: cases(256) }),
        b.add("Wide", Kind::PlainEnum { cases: cases(257) }),
        b.add("id<Thing>", generated),
        b.add("id<Name>", declared),
        b.add(
            "[int]",
            Kind::List {
                elem: TyRef::of(DescId::INT),
            },
        ),
    ]
}

/// The value number `i` of a type: they ascend, but for a `bool`, which has
/// two.
fn part<'r>(cx: &mut NativeCx<'_, 'r>, ty: DescId, i: usize) -> Value<'r> {
    let descs = cx.descs();
    let n = i as i64 - 3;
    Value::Scalar(match descs[ty].kind() {
        Kind::Bool => Scalar::Bool(i > 0),
        Kind::Int => Scalar::Int(n),
        Kind::Float => Scalar::Float(n as f64 / 2.0),
        Kind::Time => Scalar::Time(Time(n)),
        Kind::Date => Scalar::Date(Date(n as i32)),
        Kind::Duration => Scalar::Duration(Duration(n)),
        Kind::Decimal => Scalar::Decimal(Decimal(i128::from(n) << 70 | 1)),
        Kind::PlainEnum { cases } => {
            // The last cases, which need the whole width.
            Scalar::Enum((cases.len() - 210 + i) as u32)
        }
        Kind::Id {
            key: IdKey::Generated,
            ..
        } => Scalar::Uuid(Uuid((i as u128) << 64 | 7)),
        Kind::Str
        | Kind::Id {
            key: IdKey::Declared(_),
            ..
        } => {
            let text = format!("{i:04}");
            let s = NewObj::byte_string(cx, &descs[DescId::STR], text.as_bytes());
            return Value::Obj(s.unwrap());
        }
        Kind::List { .. } => {
            let mut xs = NewObj::list(cx, &descs[ty], 1).unwrap();
            xs.push_scalar(Scalar::Int(n)).unwrap();
            return Value::Obj(xs.finish().unwrap());
        }
        other => panic!("{other:?}"),
    })
}

/// Of every key type with every value type, nullable or not, and at the
/// sizes where something changes: the size hook gives what was allocated,
/// the slot hook every reference the map holds and nothing else, each as
/// often, and every part reads back as it was written.
#[test]
fn the_hooks_agree_with_the_memory_of_every_shape() {
    let mut b = DescBuilder::new();
    let types = part_types(&mut b);
    let mut maps = Vec::new();
    for (i, &key) in types.iter().enumerate() {
        for (j, &value) in types.iter().enumerate() {
            for nullable in 0..4 {
                let (k, v) = (nullable & 1 == 1, nullable & 2 == 2);
                let ty = |desc, nullable| TyRef { desc, nullable };
                let (key, value) = (ty(key, k), ty(value, v));
                // Under Miri, each type once on each side.
                let chosen = (i * 5 + 3) % types.len() == j && (i + j) % 4 == nullable;
                if cfg!(miri) && !chosen {
                    continue;
                }
                let id = b.add(format!("{key:?}: {value:?}"), Kind::Map { key, value });
                b.set_hooks(id, &MAP_HOOKS).unwrap();
                maps.push((id, key, value));
            }
        }
    }
    let descs = b.build().unwrap();
    let region = Region::new();
    let mut host = Remembers {
        host: RegionHost::new(&region, &descs),
        sizes: HashMap::new(),
    };
    let sizes: &[usize] = if cfg!(miri) {
        &[3, 33]
    } else {
        &[0, 1, 2, 3, 5, 8, 9, 31, 32, 33, 64, 65, 200]
    };
    for (at, (id, key, value)) in maps.into_iter().enumerate() {
        for &n in sizes {
            // A tree has the arrays of the small form, so a few will do.
            if cfg!(miri) && n > 3 && at % 5 != 0 {
                continue;
            }
            let n = if key.desc == DescId::BOOL {
                n.min(2)
            } else {
                n
            };
            for exact in [true, false] {
                if cfg!(miri) && !exact {
                    continue;
                }
                let cap = if exact { n } else { 0 };
                let mut cx = NativeCx::new(&mut host);
                let mut m = AscendingBuilder::with_capacity(&mut cx, &descs[id], cap).unwrap();
                let mut held = Vec::new();
                for i in 0..n {
                    let null_key = key.nullable && i == 0;
                    let k = if null_key {
                        Value::Null
                    } else {
                        part(&mut cx, key.desc, i)
                    };
                    let null_value = value.nullable && i % 3 == 1;
                    let v = if null_value {
                        Value::Null
                    } else {
                        part(&mut cx, value.desc, i)
                    };
                    for part in [&k, &v] {
                        held.extend(as_item(part).as_obj().map(|o| o.as_ptr()));
                    }
                    m.push(&mut cx, k, v).unwrap();
                }
                let m = m.finish();
                let what = || format!("{} with {n}", descs[id].name());
                check(m.val()).unwrap_or_else(|e| panic!("{}: {e}", what()));
                let obj = m.val().as_ptr();
                let form = owner::form(m.val().desc(), m.val().aux()).unwrap();
                // SAFETY: a live map, whose hooks are those of its
                // descriptor; every slot answered lies inside its block.
                let (size, mut refs) = unsafe {
                    let slots = owner::slots(obj, form);
                    assert!(slots.is_sorted(), "{}", what());
                    let refs: Vec<_> = slots
                        .iter()
                        .map(|&at| {
                            assert!(at >= HEADER_SIZE && at + 8 <= host.sizes[&obj]);
                            obj.as_ptr().cast::<u8>().add(at)
                        })
                        .filter_map(|p| NonNull::new(p.cast::<*mut ObjHeader>().read()))
                        .collect();
                    (owner::size(obj, form), refs)
                };
                assert_eq!(size, host.sizes[&obj], "{}", what());
                refs.sort();
                held.sort();
                assert_eq!(refs, held, "{}", what());

                // What was written is what is read, `null` too.
                let mut cx = NativeCx::new(&mut host);
                for (i, (k, v)) in MapRef::of(m.val()).unwrap().iter().enumerate() {
                    for (got, ty, null) in [
                        (k, key, key.nullable && i == 0),
                        (v, value, value.nullable && i % 3 == 1),
                    ] {
                        let want = if null {
                            Value::Null
                        } else {
                            part(&mut cx, ty.desc, i)
                        };
                        let same = Key::of(got).same(Key::of(as_item(&want))).unwrap();
                        assert!(same, "{}: {got:?}, not {want:?}", what());
                    }
                }
                drop(m);
                assert_eq!(region.stats().live(), 0, "{}", what());
                host.sizes.clear();
            }
        }
    }
}

/// The largest map of each shape: its size does not overflow, and the walk of
/// [`crate::rc`] comes past every reference in it to the end. Only the first
/// words of such a block are made, since the hook reads no others.
#[test]
fn the_largest_map_is_walked_to_its_last_reference() {
    let mut b = DescBuilder::new();
    let types = part_types(&mut b);
    let mut maps = Vec::new();
    for (i, &key) in types.iter().enumerate() {
        for (j, &value) in types.iter().enumerate() {
            // Under Miri, each type once on each side.
            if cfg!(miri) && (i * 5 + 3) % types.len() != j {
                continue;
            }
            let kind = Kind::Map {
                key: TyRef::nullable(key),
                value: TyRef::nullable(value),
            };
            let id = b.add("a map", kind);
            b.set_hooks(id, &MAP_HOOKS).unwrap();
            maps.push(id);
        }
    }
    let descs = b.build().unwrap();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let mut seen = [false; 3];
    assert_eq!(MOST, MAX_LEN as usize);
    for id in maps {
        let desc = &descs[id];
        let (shape, ..) = body::Shape::of_desc(&descs, desc).unwrap();
        let l = body::Layout::new(shape, MOST);
        assert!(l.size() < 1 << 40);
        let refs = usize::from(shape.key.is_ref()) + usize::from(shape.value.is_ref());
        seen[refs] = true;

        // The header, the shape and the capacity.
        const HEAD: usize = HEADER_SIZE + 8;
        let obj = cx.alloc(desc, HEAD);
        // SAFETY: a fresh block of `HEAD` bytes. Nothing holds a count of
        // it, so it is never released, and its region ends without a visit.
        unsafe {
            l.write(obj);
            obj.as_ref().aux.set(MOST as u32);
        }
        let form = owner::form(desc, MOST as u32).unwrap();
        // SAFETY: the slot hook of a map reads the header, the shape and the
        // capacity alone, and no slot is followed here.
        let next = |at: &mut u32| unsafe { owner::next_slot(obj, form, at) };
        let slots = refs * MOST;
        let mut at = 0;
        assert_eq!(next(&mut at), (slots > 0).then_some(HEAD));
        if slots == 0 {
            continue;
        }
        // The slots lie side by side, so a place moves on by one for each.
        // Only the last three are walked.
        at += slots as u32 - 4;
        let mut found = Vec::new();
        while let Some(offset) = next(&mut at) {
            found.push(offset);
        }
        let last: Vec<_> = (slots - 3..slots).map(|i| HEAD + i * 8).collect();
        assert_eq!(found, last, "{refs} references an entry");
        // Where both parts are references, the walk uses its last place.
        assert_eq!(
            at,
            if refs == 2 {
                u32::MAX
            } else {
                slots as u32 + 1
            }
        );
        assert_eq!(next(&mut at), None);
    }
    assert_eq!(seen, [true; 3]);
}
