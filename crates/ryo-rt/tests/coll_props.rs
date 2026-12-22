//! Long runs of random operations on lists and maps, beside the same
//! operations on a `Vec` and a `BTreeMap`: the content, the structure's own
//! rules after each step, and that a count taken earlier never sees a
//! change (§6.2).

mod coll_support;

use std::collections::BTreeMap;

use coll_support::*;
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed, TestRunner};
use ryo_rt::abi::{Item, NativeCx, Owned, Value};
use ryo_rt::cmp;
use ryo_rt::coll::testing::{check_list, check_map};
use ryo_rt::coll::{
    AscendingBuilder, CollError, ListIter, ListMut, MapIter, MapMut, MapRef, RangeEnd, list_slice,
    map_from_entries, map_merged, map_with, map_without,
};
use ryo_rt::desc::{DescId, DescTable, IdKey, Kind, OwnerBodies, TyRef};
use ryo_rt::layout::Scalar;
use ryo_rt::region::{Region, RegionHost};

/// `cases` cases; under Miri one, the same each time.
fn config(cases: u32) -> Config {
    if cfg!(miri) {
        Config {
            cases: 1,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(7),
            ..Config::default()
        }
    } else {
        Config {
            cases,
            failure_persistence: None,
            ..Config::default()
        }
    }
}

/// An element of the reference list: `None` is `null`.
type Elem = Option<i64>;

#[derive(Clone, Debug)]
enum ListOp {
    Push(Elem),
    Extend(Vec<Elem>),
    ExtendSelf,
    Insert(i64, Elem),
    RemoveAt(i64),
    Pop,
    Set(i64, Elem),
    Clear,
    Sort,
    Reverse,
    Slice(i64, i64, bool),
    Reserve(usize),
    Keep,
    Forget,
}

fn list_ops() -> impl Strategy<Value = Vec<ListOp>> {
    let elem = || prop_oneof![1 => Just(None), 4 => (-50_i64..50).prop_map(Some)];
    let index = || prop_oneof![9 => 0_i64..90, 1 => -2_i64..200];
    let op = prop_oneof![
        8 => elem().prop_map(ListOp::Push),
        2 => vec(elem(), 0..12).prop_map(ListOp::Extend),
        1 => Just(ListOp::ExtendSelf),
        4 => (index(), elem()).prop_map(|(i, v)| ListOp::Insert(i, v)),
        4 => index().prop_map(ListOp::RemoveAt),
        3 => Just(ListOp::Pop),
        4 => (index(), elem()).prop_map(|(i, v)| ListOp::Set(i, v)),
        1 => (0_u8..4).prop_map(|n| if n == 0 { ListOp::Clear } else { ListOp::Pop }),
        1 => Just(ListOp::Sort),
        1 => Just(ListOp::Reverse),
        2 => (0_i64..40, 0_i64..200, any::<bool>()).prop_map(|(a, b, e)| ListOp::Slice(a, b, e)),
        1 => (0..sized(100, 9)).prop_map(ListOp::Reserve),
        3 => Just(ListOp::Keep),
        1 => Just(ListOp::Forget),
    ];
    vec(op, sized(1, 14)..sized(250, 15))
}

/// The element as a value of the list's type; a type without `null` has a
/// number of its own for it.
fn elem<'r>(cx: &mut NativeCx<'_, 'r>, t: &Types, ty: DescId, v: Elem) -> Value<'r> {
    match v {
        None if ty == t.maybe_ints || ty == t.maybe_strs => Value::Null,
        v if ty == t.ints || ty == t.maybe_ints => int(v.unwrap_or(1_000)),
        // As long as their order is that of the numbers.
        v => str_value(cx, &format!("{:04}", v.unwrap_or(1_000) + 5_000)),
    }
}

fn shown_all(all: &[Elem], show: impl Fn(Elem) -> String) -> String {
    let all: Vec<_> = all.iter().map(|&v| show(v)).collect();
    format!("[{}]", all.join(", "))
}

fn list_run(ops: &[ListOp], kind: usize) {
    with!(|t, region, cx| {
        let ty = [t.ints, t.maybe_ints, t.strs, t.maybe_strs][kind];
        let nullable = kind % 2 == 1;
        // Where the type has no `null`, its number stands for it.
        let norm = |v: Elem| {
            if nullable {
                v
            } else {
                Some(v.unwrap_or(1_000))
            }
        };
        let text = |v: Elem| match norm(v) {
            None => "null".to_owned(),
            Some(v) if kind < 2 => v.to_string(),
            Some(v) => format!("\"{:04}\"", v + 5_000),
        };
        let mut xs = list(&mut cx, ty, []);
        let mut model: Vec<Elem> = Vec::new();
        let mut kept: Vec<(Owned<'_>, Vec<Elem>)> = Vec::new();
        for op in ops {
            let len = model.len();
            let mut m = ListMut::of(&cx, &mut xs).unwrap();
            let bad = |i: i64| CollError::Index { index: i, len };
            match op.clone() {
                ListOp::Push(v) => {
                    let e = elem(&mut cx, t, ty, v);
                    m.push(&mut cx, e).unwrap();
                    model.push(norm(v));
                }
                ListOp::Extend(all) => {
                    let values: Vec<_> = all.iter().map(|&v| elem(&mut cx, t, ty, v)).collect();
                    let ys = list(&mut cx, ty, values);
                    m.extend(&mut cx, &ys).unwrap();
                    model.extend(all.into_iter().map(norm));
                }
                ListOp::ExtendSelf if len < sized(200, 20) => {
                    let ys = xs.clone();
                    ListMut::of(&cx, &mut xs)
                        .unwrap()
                        .extend(&mut cx, &ys)
                        .unwrap();
                    model.extend_from_within(..);
                }
                ListOp::ExtendSelf => {}
                ListOp::Insert(i, v) => {
                    let e = elem(&mut cx, t, ty, v);
                    let r = m.insert(&mut cx, i, e);
                    if (0..=len as i64).contains(&i) {
                        r.unwrap();
                        model.insert(i as usize, norm(v));
                    } else {
                        assert_eq!(r, Err(bad(i)));
                    }
                }
                ListOp::RemoveAt(i) => {
                    let r = m.remove_at(&mut cx, i);
                    if (0..len as i64).contains(&i) {
                        assert_eq!(show_value(&r.unwrap()), text(model.remove(i as usize)));
                    } else {
                        assert_eq!(r.unwrap_err(), bad(i));
                    }
                }
                ListOp::Pop => {
                    let v = m.pop(&mut cx).unwrap();
                    assert_eq!(v.map(|v| show_value(&v)), model.pop().map(text));
                }
                ListOp::Set(i, v) => {
                    let e = elem(&mut cx, t, ty, v);
                    let r = m.set(&mut cx, i, e);
                    if (0..len as i64).contains(&i) {
                        let old = core::mem::replace(&mut model[i as usize], norm(v));
                        assert_eq!(show_value(&r.unwrap()), text(old));
                    } else {
                        assert_eq!(r.unwrap_err(), bad(i));
                    }
                }
                ListOp::Clear => {
                    m.clear(&mut cx).unwrap();
                    model.clear();
                }
                ListOp::Sort => {
                    m.sort(&mut cx).unwrap();
                    model.sort();
                }
                ListOp::Reverse => {
                    m.reverse(&mut cx).unwrap();
                    model.reverse();
                }
                ListOp::Slice(a, b, included) => {
                    let (end, e) = if included {
                        (RangeEnd::Included, b + 1)
                    } else {
                        (RangeEnd::Excluded, b)
                    };
                    let part = list_slice(&mut cx, &xs, a, b, end);
                    if a <= e && e <= len as i64 {
                        xs = part.unwrap();
                        model = model[a as usize..e as usize].to_vec();
                    } else {
                        assert!(matches!(part, Err(CollError::Range { .. })));
                    }
                }
                ListOp::Reserve(n) => m.reserve(&mut cx, n).unwrap(),
                ListOp::Keep => kept.push((xs.clone(), model.clone())),
                ListOp::Forget => {
                    kept.pop();
                }
            }
            check_list(xs.val()).unwrap();
            assert_eq!(xs.val().list_len(), Some(model.len()));
        }
        kept.push((xs, model));
        for (xs, model) in kept {
            assert_eq!(shown(&xs), shown_all(&model, text));
            check_list(xs.val()).unwrap();
            let items: Vec<_> = ListIter::new(xs).unwrap().map(|v| show_value(&v)).collect();
            assert!(items.into_iter().eq(model.into_iter().map(text)));
        }
    });
}

#[derive(Clone, Debug)]
enum MapOp {
    Insert(Elem, i64),
    Remove(Elem),
    With(Elem, i64),
    Without(Elem),
    Get(Elem),
    Merge(Vec<(Elem, i64)>),
    /// Takes away the keys of a span, so that maps shrink too.
    Drain(i64, i64),
    Filter(i64),
    Clear,
    Reserve(usize),
    Keep,
    Forget,
}

/// Operations on keys below `keys`.
fn map_ops(keys: i64, len: usize) -> impl Strategy<Value = Vec<MapOp>> {
    let key = move || prop_oneof![1 => Just(None), 40 => (0..keys).prop_map(Some)];
    let entry = move || (key(), 0_i64..1_000);
    let op = prop_oneof![
        14 => entry().prop_map(|(k, v)| MapOp::Insert(k, v)),
        6 => key().prop_map(MapOp::Remove),
        2 => entry().prop_map(|(k, v)| MapOp::With(k, v)),
        1 => key().prop_map(MapOp::Without),
        3 => key().prop_map(MapOp::Get),
        2 => vec(entry(), 0..sized(40, 12)).prop_map(MapOp::Merge),
        1 => (0..keys, 0..keys / sized(2, 9) as i64).prop_map(|(a, n)| MapOp::Drain(a, a + n)),
        1 => (0_i64..9).prop_map(|n| if n == 0 { MapOp::Clear } else { MapOp::Filter(n) }),
        1 => (0..sized(200, 40)).prop_map(MapOp::Reserve),
        2 => Just(MapOp::Keep),
        1 => Just(MapOp::Forget),
    ];
    vec(op, sized(1, len - 1)..len)
}

const KINDS: usize = 6;

/// The kinds of map: the type, whether keys can be `null`, and texts for
/// keys and values. Each writes the number `k` so that the order of the keys
/// is that of the numbers.
struct Form {
    ty: DescId,
    null_key: bool,
    kind: usize,
}

impl Form {
    fn new(t: &Types, kind: usize) -> Form {
        let (ty, null_key) = [
            (t.int_int, false),
            (t.maybe_str_int, true),
            (t.str_str, false),
            (t.maybe_float_str, true),
            (t.floats_int, false),
            (t.str_ints, false),
        ][kind];
        Form { ty, null_key, kind }
    }

    /// The number that stands for a key: `None` where the type has it.
    fn norm(&self, k: Elem) -> Elem {
        if self.null_key {
            k
        } else {
            Some(k.unwrap_or(-1))
        }
    }

    fn key<'r>(&self, cx: &mut NativeCx<'_, 'r>, t: &Types, k: Elem) -> Value<'r> {
        let Some(k) = self.norm(k) else {
            return Value::Null;
        };
        match self.kind {
            0 => int(k),
            // Alike in more than an image tells.
            1 => str_value(cx, &format!("a shared prefix{:04}", k + 1)),
            2 | 5 => str_value(cx, &format!("{:04}", k + 1)),
            3 => float(k as f64 / 8.0 - 3.0),
            _ => {
                let parts = [(k + 1) / 16, (k + 1) % 16].map(|v| float(v as f64));
                Value::Obj(list(cx, t.floats, parts))
            }
        }
    }

    fn value<'r>(&self, cx: &mut NativeCx<'_, 'r>, t: &Types, v: i64) -> Value<'r> {
        match self.kind {
            0 | 1 | 4 => int(v),
            2 | 3 => str_value(cx, &v.to_string()),
            _ => Value::Obj(ints(cx, t, &[v, 0])),
        }
    }

    fn shown(&self, v: i64) -> String {
        match self.kind {
            0 | 1 | 4 => v.to_string(),
            2 | 3 => format!("\"{v}\""),
            _ => format!("[{v}, 0]"),
        }
    }
}

type Model = BTreeMap<Elem, i64>;

/// The map holds the entries of the model, in its order.
fn same(cx: &mut NativeCx<'_, '_>, t: &Types, form: &Form, m: &Owned<'_>, model: &Model) {
    let read = MapRef::of(m.val()).unwrap();
    assert_eq!(read.len(), model.len());
    for ((k, v), (&x, &y)) in read.iter().zip(model) {
        let x = form.key(cx, t, x);
        assert_eq!((show(k), show(v)), (show_value(&x), form.shown(y)));
    }
}

fn map_run(ops: &[MapOp], kind: usize, every: usize) {
    with!(|t, region, cx| {
        let form = Form::new(t, kind);
        let desc = &t.descs[form.ty];
        let mut m = map_from_entries(&mut cx, desc, []).unwrap();
        let mut model = Model::new();
        let mut kept: Vec<(Owned<'_>, Model)> = Vec::new();
        for (step, op) in ops.iter().enumerate() {
            let shown_old = |v: Option<i64>| v.map(|v| form.shown(v));
            match op.clone() {
                MapOp::Insert(k, v) => {
                    let entry = (form.key(&mut cx, t, k), form.value(&mut cx, t, v));
                    let mut var = MapMut::of(&cx, &mut m).unwrap();
                    let old = var.insert(&mut cx, entry.0, entry.1).unwrap();
                    let want = model.insert(form.norm(k), v);
                    assert_eq!(old.map(|v| show_value(&v)), shown_old(want));
                }
                MapOp::Remove(k) => {
                    let key = form.key(&mut cx, t, k);
                    let mut var = MapMut::of(&cx, &mut m).unwrap();
                    let old = var.remove(&mut cx, item(&key)).unwrap();
                    let want = model.remove(&form.norm(k));
                    assert_eq!(old.map(|v| show_value(&v)), shown_old(want));
                }
                MapOp::With(k, v) => {
                    let entry = (form.key(&mut cx, t, k), form.value(&mut cx, t, v));
                    m = map_with(&mut cx, m.clone(), entry.0, entry.1).unwrap();
                    model.insert(form.norm(k), v);
                }
                MapOp::Without(k) => {
                    let key = form.key(&mut cx, t, k);
                    m = map_without(&mut cx, m.clone(), item(&key)).unwrap();
                    model.remove(&form.norm(k));
                }
                MapOp::Get(k) => {
                    let key = form.key(&mut cx, t, k);
                    let got = MapRef::of(m.val()).unwrap().get(item(&key)).unwrap();
                    let want = model.get(&form.norm(k)).copied();
                    assert_eq!(got.map(show), shown_old(want));
                }
                MapOp::Merge(all) => {
                    let entries: Vec<_> = all
                        .iter()
                        .map(|&(k, v)| (form.key(&mut cx, t, k), form.value(&mut cx, t, v)))
                        .collect();
                    let other = map_from_entries(&mut cx, desc, entries).unwrap();
                    m = map_merged(&mut cx, m, &other).unwrap();
                    model.extend(all.into_iter().map(|(k, v)| (form.norm(k), v)));
                }
                MapOp::Drain(a, b) => {
                    for k in a..b {
                        let key = form.key(&mut cx, t, Some(k));
                        let mut var = MapMut::of(&cx, &mut m).unwrap();
                        let old = var.remove(&mut cx, item(&key)).unwrap();
                        assert_eq!(old.is_some(), model.remove(&Some(k)).is_some());
                    }
                }
                // What `filter` does.
                MapOp::Filter(n) => {
                    let mut b = AscendingBuilder::new(&mut cx, desc).unwrap();
                    for (i, (k, v)) in MapIter::new(m.clone()).unwrap().enumerate() {
                        if i as i64 % n != 0 {
                            b.push(&mut cx, k, v).unwrap();
                        }
                    }
                    m = b.finish();
                    let mut i = -1;
                    model.retain(|_, _| {
                        i += 1;
                        i % n != 0
                    });
                }
                MapOp::Clear => {
                    MapMut::of(&cx, &mut m).unwrap().clear(&mut cx).unwrap();
                    model.clear();
                }
                MapOp::Reserve(n) => {
                    MapMut::of(&cx, &mut m)
                        .unwrap()
                        .reserve(&mut cx, n)
                        .unwrap();
                }
                MapOp::Keep => kept.push((m.clone(), model.clone())),
                MapOp::Forget => {
                    kept.pop();
                }
            }
            assert_eq!(m.val().aux() as usize, model.len());
            if step % every == 0 {
                check_map(m.val()).unwrap();
            }
        }
        kept.push((m, model));
        for (m, model) in &kept {
            check_map(m.val()).unwrap();
            same(&mut cx, t, &form, m, model);
            // Built anew in another order, it is equal and hashes alike.
            let entries: Vec<_> = model
                .iter()
                .rev()
                .map(|(&k, &v)| (form.key(&mut cx, t, k), form.value(&mut cx, t, v)))
                .collect();
            let again = map_from_entries(&mut cx, desc, entries).unwrap();
            assert!(equal(m.val(), again.val()));
            assert_eq!(hash(m.val()), hash(again.val()));
        }
    });
}

proptest! {
    #![proptest_config(config(200))]

    #[test]
    fn a_list_does_what_a_vec_does(ops in list_ops(), kind in 0_usize..4) {
        list_run(&ops, kind);
    }

    /// Few keys, so that most operations meet one that is there, and maps
    /// that go between their two forms.
    #[test]
    fn a_map_does_what_a_tree_map_does(
        ops in map_ops(70, sized(160, 20)),
        kind in 0_usize..KINDS,
    ) {
        map_run(&ops, kind, 1);
    }
}

/// Trees of three levels.
///
/// Each case is long, so `PROPTEST_CASES`, which sets the number for a
/// `proptest!`, counts for a tenth here.
#[test]
#[cfg_attr(miri, ignore = "too large for it, and like the one above")]
fn a_large_map_does_what_a_tree_map_does() {
    let cases = Config::default().cases / 10;
    let runs = (map_ops(3_000, 1_500), 0_usize..KINDS);
    TestRunner::new(config(cases))
        .run(&runs, |(ops, kind)| {
            map_run(&ops, kind, 60);
            Ok(())
        })
        .unwrap();
}

/// Sizes no run above reaches, with keys that come in every kind of order,
/// and removal down to nothing.
#[test]
fn a_map_grows_and_shrinks_in_every_order() {
    let n = sized(20_000, 36) as i64;
    type Order = fn(i64, i64) -> i64;
    let orders: [(&str, Order); 4] = [
        ("ascending", |i, _| i),
        ("descending", |i, n| n - 1 - i),
        ("scattered", |i, n| i * 1_009 % n),
        ("from both ends", |i, n| {
            if i % 2 == 0 { i / 2 } else { n - 1 - i / 2 }
        }),
    ];
    let t = types();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    for (building, build) in orders {
        for (taking, take) in orders {
            if cfg!(miri) && (building != taking || building == "ascending") {
                continue;
            }
            let mut m = squares(&mut cx, t, (0..n).map(|i| build(i, n)));
            let mut var = MapMut::of(&cx, &mut m).unwrap();
            for i in 0..n {
                let k = take(i, n);
                let got = var.remove(&mut cx, item(&int(k))).unwrap();
                assert!(got.is_some(), "{building}, {taking}: {k}");
                if i % (n / 4) == 0 {
                    check_map(var.read().val()).unwrap();
                    // And a few come back.
                    let v = var.insert(&mut cx, int(k), int(0)).unwrap();
                    assert!(v.is_none());
                    let v = var.remove(&mut cx, item(&int(k))).unwrap();
                    assert!(matches!(v.as_ref().map(item), Some(Item::Scalar(_))));
                }
            }
            assert!(var.is_empty());
            check_map(m.val()).unwrap();
        }
    }
    assert_eq!(region.stats().live(), 0);
}

/// Two elements that are one and the same: the object itself, or the same
/// bits, which tells the zeros and the NaNs of a `float` apart.
fn identical(a: Item<'_>, b: Item<'_>) -> bool {
    match (a, b) {
        (Item::Null, Item::Null) => true,
        (Item::Scalar(Scalar::Float(a)), Item::Scalar(Scalar::Float(b))) => {
            a.to_bits() == b.to_bits()
        }
        (Item::Scalar(a), Item::Scalar(b)) => a == b,
        (Item::Obj(a), Item::Obj(b)) => a.ptr_eq(b),
        _ => false,
    }
}

/// An element of `ty` for a sort: of few different ones, so that equal ones
/// meet, and near each other where a comparison goes by parts.
fn sorted_elem<'r>(cx: &mut NativeCx<'_, 'r>, descs: &DescTable, ty: DescId, n: u64) -> Value<'r> {
    const FLOATS: [u64; 8] = [
        0,
        1 << 63,
        0x7ff8_0000_0000_0000,
        0xfff0_0000_0000_0001,
        0x7ff0_0000_0000_0000,
        0xfff0_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0xbff0_0000_0000_0000,
    ];
    const TEXTS: [&str; 8] = [
        "",
        "a",
        "aaaaaaa",
        "aaaaaaa\0",
        "aaaaaaaa",
        "aaaaaaaa\0",
        "aaaaaaaab",
        "aaaaaaab",
    ];
    let at = n as usize % 8;
    match descs[ty].kind() {
        Kind::Float => float(f64::from_bits(FLOATS[at])),
        Kind::Str | Kind::Bytes => Value::Obj(bytes(cx, ty, TEXTS[at].as_bytes())),
        Kind::Id {
            key: IdKey::Declared(DescId::STR),
            ..
        } => str_value(cx, TEXTS[at]),
        _ => sample(cx, ty, n),
    }
}

proptest! {
    #![proptest_config(config(400))]

    /// `sort` puts every element where a sort that compares two elements at
    /// a time through [`cmp::cmp`] puts it, equal ones too: of every ordered
    /// type, nullable or not.
    #[test]
    #[cfg_attr(miri, ignore = "its table is large; `sort` runs in `coll_lists.rs`")]
    fn sort_agrees_with_the_order_of_values(
        kind in 0_usize..18,
        nullable in any::<bool>(),
        numbers in vec(0_u64..40, 0..70),
    ) {
        let mut b = Build::new();
        let elem = key_types(&mut b).all[kind];
        let ty = b.list(TyRef { desc: elem, nullable });
        let descs = b.b.build().unwrap();
        let region = Region::new();
        let mut host = RegionHost::new(&region, &descs);
        let mut cx = host.cx();
        let values: Vec<_> = numbers
            .into_iter()
            .map(|n| match n {
                0..8 if nullable => Value::Null,
                n => sorted_elem(&mut cx, &descs, elem, n),
            })
            .collect();
        let given = list(&mut cx, ty, values);
        let (mut fast, mut slow) = (given.clone(), given.clone());
        let before = shown(&given);
        ListMut::of(&cx, &mut fast).unwrap().sort(&mut cx).unwrap();
        ListMut::of(&cx, &mut slow)
            .unwrap()
            .sort_by::<CollError>(&mut cx, |_, a, b| Ok(cmp::cmp(&OwnerBodies, a, b)?))
            .unwrap();
        check_list(fast.val()).unwrap();
        prop_assert_eq!(shown(&given), before);
        let len = given.val().list_len().unwrap();
        prop_assert_eq!(fast.val().list_len(), Some(len));
        for i in 0..len {
            let (a, b) = (fast.val().list_get(i).unwrap(), slow.val().list_get(i).unwrap());
            prop_assert!(identical(a, b), "element {i}: {a:?}, not {b:?}");
        }
        drop((given, fast, slow));
        prop_assert_eq!(region.stats().live(), 0);
    }
}
