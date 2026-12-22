//! Maps: what a program may ask of one (§5.3(2), (3), §6.3, §7.4(3),
//! §7.6(5), §26.2, Annex B.1), the faults, and that no change reaches
//! another holder (§6.2).

mod coll_support;

use core::cmp::Ordering;

use coll_support::*;
use ryo_rt::abi::{FaultKind, Item, NewObj, Owned, Value, WriteError};
use ryo_rt::cmp;
use ryo_rt::coll::testing::{check_map, map_block};
use ryo_rt::coll::{
    AscendingBuilder, CollError, ListMut, MapBuilder, MapMut, MapRef, map_empty, map_entry_owned,
    map_from_entries, map_get_owned, map_merged, map_with, map_without,
};
use ryo_rt::desc::{DescBuilder, DescId, Kind, OwnerBodies, TyRef};
use ryo_rt::handle::{Resource, new_object};
use ryo_rt::layout::{MAX_LEN, Scalar};
use ryo_rt::rc::{CopyError, make_unique};
use ryo_rt::region::{Region, RegionHost};

fn key(v: i64) -> Item<'static> {
    Item::Scalar(Scalar::Int(v))
}

/// Every ordered type is a key type, `null` among its values where it is
/// nullable: entries put in in any order come out in the order of §6.3, and
/// each key finds its own.
#[test]
fn a_map_of_every_key_type_ascends() {
    let mut b = Build::new();
    let kinds = key_types(&mut b);
    let maps: Vec<_> = kinds
        .all
        .iter()
        .step_by(sized(1, 4))
        .flat_map(|&k| [TyRef::of(k), TyRef::nullable(k)])
        .map(|k| (k, b.map(k, INT)))
        .collect();
    let descs = b.b.build().unwrap();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    for (ty, map) in maps {
        for &n in if cfg!(miri) { &[3][..] } else { &[3, 30, 120] } {
            let mut b = MapBuilder::new(&mut cx, &descs[map]).unwrap();
            let make = |cx: &mut _, i| {
                if ty.nullable && i == n / 2 {
                    Value::Null
                } else {
                    sample(cx, ty.desc, i)
                }
            };
            for i in 0..n {
                let k = make(&mut cx, i);
                b.push(&mut cx, k, int(i as i64)).unwrap();
            }
            let m = b.finish();
            let what = descs[map].name();
            check_map(m.val()).unwrap_or_else(|e| panic!("{what}: {e}"));
            let read = MapRef::of(m.val()).unwrap();
            let mut before: Option<Item<'_>> = None;
            for (i, (k, _)) in read.iter().enumerate() {
                if let Some(before) = before {
                    assert_eq!(
                        cmp::cmp(&OwnerBodies, before, k),
                        Ok(Ordering::Less),
                        "{what}"
                    );
                }
                assert!(
                    k.is_null() == (i == 0 && ty.nullable),
                    "null comes first: {what}"
                );
                before = Some(k);
            }
            // The last entry given for a key is the one that counts.
            for i in 0..n {
                let k = make(&mut cx, i);
                let last = (0..n).rev().find(|&j| {
                    let other = make(&mut cx, j);
                    cmp::eq(&OwnerBodies, item(&k), item(&other)).unwrap()
                });
                let got = read.get(item(&k)).unwrap().unwrap();
                assert_eq!(show(got), last.unwrap().to_string(), "{what}");
                assert!(read.has(item(&k)).unwrap());
            }
        }
    }
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn the_empty_map_has_nothing() {
    with!(|t, region, cx| {
        let m = map_empty(&mut cx, &t.descs[t.str_int]).unwrap();
        let read = MapRef::of(m.val()).unwrap();
        assert!(read.is_empty() && read.iter().next().is_none());
        assert_eq!(read.iter().len(), 0);
        let k = str_value(&mut cx, "");
        assert!(read.get(item(&k)).unwrap().is_none());
        assert!(!read.has(item(&k)).unwrap());
        check_map(m.val()).unwrap();
        let none = map_from_entries(&mut cx, &t.descs[t.str_int], []).unwrap();
        assert!(equal(m.val(), none.val()));
    });
}

#[test]
fn a_later_entry_of_a_literal_replaces_an_earlier() {
    with!(|t, region, cx| {
        let m = prices(
            &mut cx,
            t,
            &[("b", 1), ("a", 2), ("b", 3), ("c", 4), ("b", 5)],
        );
        assert_eq!(shown(&m), r#"["a": 2, "b": 5, "c": 4]"#);
        // The key that was there stays.
        let (first, second) = (text(&mut cx, "k"), text(&mut cx, "k"));
        let entries = [(&first, 1), (&second, 2)].map(|(k, v)| (Value::Obj(k.clone()), int(v)));
        let m = map_from_entries(&mut cx, &t.descs[t.str_int], entries).unwrap();
        let (k, v) = MapRef::of(m.val()).unwrap().iter().next().unwrap();
        assert!(k.as_obj().unwrap().ptr_eq(first.val()));
        assert_eq!(show(v), "2");
        assert_eq!(second.val().count(), 1);
    });
}

/// §7.6(5): the language has one `null` for both, and Rust can tell.
#[test]
fn an_absent_key_and_a_null_value_are_told_apart() {
    with!(|t, region, cx| {
        for n in [2, 60] {
            let entries: Vec<_> = (0..n)
                .map(|i| (int(i), if i % 2 == 0 { int(i) } else { Value::Null }))
                .collect();
            let mut m = map_from_entries(&mut cx, &t.descs[t.int_maybe_int], entries).unwrap();
            check_map(m.val()).unwrap();
            let read = MapRef::of(m.val()).unwrap();
            assert!(matches!(
                read.get(key(0)),
                Ok(Some(Item::Scalar(Scalar::Int(0))))
            ));
            assert!(matches!(read.get(key(1)), Ok(Some(Item::Null))));
            assert!(matches!(read.get(key(n)), Ok(None)));
            assert!(read.has(key(1)).unwrap() && !read.has(key(n)).unwrap());
            assert!(matches!(map_get_owned(&m, key(1)), Ok(Some(Value::Null))));
            assert!(matches!(map_get_owned(&m, key(-1)), Ok(None)));
            let mut var = MapMut::of(&cx, &mut m).unwrap();
            assert!(matches!(var.remove(&mut cx, key(1)), Ok(Some(Value::Null))));
            assert!(matches!(var.remove(&mut cx, key(1)), Ok(None)));
            assert!(matches!(var.insert(&mut cx, int(1), Value::Null), Ok(None)));
            assert!(matches!(
                var.insert(&mut cx, int(1), int(4)),
                Ok(Some(Value::Null))
            ));
        }
        // References too, whose null is a word of the slot.
        let (k, v) = (str_value(&mut cx, "k"), Value::Null);
        let m = map_from_entries(&mut cx, &t.descs[t.str_maybe_str], [(k, v)]).unwrap();
        assert_eq!(shown(&m), r#"["k": null]"#);
    });
}

#[test]
fn both_zeros_are_one_key_stored_as_the_positive_one_and_nan_is_one_key() {
    with!(|t, region, cx| {
        let f = |v| Item::Scalar(Scalar::Float(v));
        let bits = |v: Item<'_>| match v {
            Item::Scalar(Scalar::Float(v)) => v.to_bits(),
            other => panic!("{other:?}"),
        };
        for zeros in [[-0.0, 0.0], [0.0, -0.0]] {
            let entries = zeros.map(|z| (float(z), int(1)));
            let m = map_from_entries(&mut cx, &t.descs[t.float_int], entries).unwrap();
            let read = MapRef::of(m.val()).unwrap();
            assert_eq!(read.len(), 1);
            assert_eq!(bits(read.iter().next().unwrap().0), 0);
            assert!(read.has(f(0.0)).unwrap() && read.has(f(-0.0)).unwrap());
        }
        // By every way in.
        let ty = &t.descs[t.float_int];
        let empty = map_empty(&mut cx, ty).unwrap();
        let with = map_with(&mut cx, empty, float(-0.0), int(1)).unwrap();
        let mut b = AscendingBuilder::new(&mut cx, ty).unwrap();
        b.push(&mut cx, float(-0.0), int(1)).unwrap();
        let ascending = b.finish();
        for m in [&with, &ascending] {
            assert_eq!(
                bits(MapRef::of(m.val()).unwrap().iter().next().unwrap().0),
                0
            );
        }

        let nans = [f64::NAN, -f64::NAN, f64::from_bits(0x7ff0_0000_0000_0001)];
        let entries: Vec<_> = nans
            .iter()
            .chain(&[1.0])
            .map(|&v| (float(v), int(1)))
            .collect();
        let mut m = map_from_entries(&mut cx, ty, entries).unwrap();
        assert_eq!(shown(&m), "[1.0: 1, NaN: 1]");
        let gone = MapMut::of(&cx, &mut m).unwrap().remove(&mut cx, f(nans[1]));
        assert!(gone.unwrap().is_some());

        // Inside a composite key the zero stays as it is (SFI-122), and the
        // keys are equal all the same.
        let negative = list(&mut cx, t.floats, [float(-0.0)]);
        let positive = list(&mut cx, t.floats, [float(0.0)]);
        let entries = [(Value::Obj(negative.clone()), int(1))];
        let m = map_from_entries(&mut cx, &t.descs[t.floats_int], entries).unwrap();
        let read = MapRef::of(m.val()).unwrap();
        assert!(read.has(Item::Obj(positive.val())).unwrap());
        assert_eq!(shown(&m), "[[-0.0]: 1]");
    });
}

#[test]
fn an_assignment_adds_or_replaces_an_entry() {
    with!(|t, region, cx| {
        let mut m = prices(&mut cx, t, &[("b", 1)]);
        let assign = |cx: &mut _, m: &mut _, k: &str, v: i64| {
            let k = str_value(cx, k);
            let old = MapMut::of(cx, m).unwrap().insert(cx, k, int(v)).unwrap();
            old.map(|v| show_value(&v))
        };
        assert_eq!(assign(&mut cx, &mut m, "a", 2), None);
        assert_eq!(assign(&mut cx, &mut m, "c", 3), None);
        assert_eq!(assign(&mut cx, &mut m, "b", 4), Some("1".to_owned()));
        assert_eq!(shown(&m), r#"["a": 2, "b": 4, "c": 3]"#);
        check_map(m.val()).unwrap();
    });
}

/// Each size on both sides of a doubling, and both forms.
const SIZES: &[i64] = if cfg!(miri) {
    &[1, 33]
} else {
    &[1, 4, 5, 32, 33, 64, 500]
};

#[test]
fn a_shared_map_is_copied_once_and_only_when_it_changes() {
    with!(|t, region, cx| {
        for &n in SIZES {
            for change in ["add", "replace", "remove", "clear", "reserve", "same"] {
                if cfg!(miri) && n > 1 && ["replace", "clear", "same"].contains(&change) {
                    continue;
                }
                let mut m = squares(&mut cx, t, 0..n);
                let kept = m.clone();
                let before = shown(&kept);
                let allocated = region.stats().allocated;
                let mut var = MapMut::of(&cx, &mut m).unwrap();
                let len = match change {
                    "add" => {
                        assert!(var.insert(&mut cx, int(-1), int(0)).unwrap().is_none());
                        n + 1
                    }
                    "replace" => {
                        assert!(var.insert(&mut cx, int(0), int(7)).unwrap().is_some());
                        n
                    }
                    "remove" => {
                        assert!(var.remove(&mut cx, key(n / 2)).unwrap().is_some());
                        n - 1
                    }
                    "clear" => {
                        var.clear(&mut cx).unwrap();
                        0
                    }
                    "reserve" => {
                        var.reserve(&mut cx, sized(1_000, 100)).unwrap();
                        n
                    }
                    _ => {
                        // What changes nothing copies nothing.
                        assert!(var.remove(&mut cx, key(-5)).unwrap().is_none());
                        var.reserve(&mut cx, 0).unwrap();
                        n
                    }
                };
                let copies = u64::from(change != "same");
                assert_eq!(
                    region.stats().allocated,
                    allocated + copies,
                    "{change} of {n}"
                );
                assert_eq!(m.val().ptr_eq(kept.val()), change == "same");
                assert_eq!(m.val().aux(), len as u32);
                assert_eq!(shown(&kept), before, "{change} of {n}");
                check_map(m.val()).unwrap();
                check_map(kept.val()).unwrap();
            }
        }
    });
}

/// A copy takes a count of every key and value, and gives them back.
#[test]
fn a_copy_holds_its_own_counts() {
    with!(|t, region, cx| {
        for n in [3, 50] {
            let texts: Vec<_> = (0..n).map(|i| text(&mut cx, &format!("{i:02}"))).collect();
            let entries: Vec<_> = texts
                .iter()
                .map(|s| (Value::Obj(s.clone()), Value::Obj(s.clone())))
                .collect();
            let m = map_from_entries(&mut cx, &t.descs[t.str_str], entries).unwrap();
            let counts = |want: &[u32]| {
                let got: Vec<_> = texts.iter().map(|s| s.val().count()).collect();
                assert!(got.iter().all(|c| want.contains(c)), "{got:?}");
            };
            counts(&[3]);
            let other = map_without(&mut cx, m.clone(), Item::Obj(texts[1].val())).unwrap();
            assert_eq!(texts[1].val().count(), 3);
            counts(&[5, 3]);
            drop(m);
            counts(&[3, 1]);
            drop(other);
            counts(&[1]);
        }
    });
}

#[test]
fn with_and_without_give_a_new_map() {
    with!(|t, region, cx| {
        for &n in SIZES {
            let m = squares(&mut cx, t, 0..n);
            let more = map_with(&mut cx, m.clone(), int(n), int(1)).unwrap();
            let fewer = map_without(&mut cx, m.clone(), key(0)).unwrap();
            let same = map_without(&mut cx, m.clone(), key(n)).unwrap();
            assert_eq!(m.val().aux() as i64, n);
            assert_eq!(more.val().aux() as i64, n + 1);
            assert_eq!(fewer.val().aux() as i64, n - 1);
            assert!(same.val().ptr_eq(m.val()), "nothing to leave out");
            drop(same);
            // Held by nobody else, a map changes where it is.
            let at = m.val().as_ptr();
            let m = map_with(&mut cx, m, int(0), int(3)).unwrap();
            assert_eq!(m.val().as_ptr(), at);
            for m in [&m, &more, &fewer] {
                check_map(m.val()).unwrap();
            }
        }
    });
}

#[test]
fn merged_has_the_entries_of_both_and_the_values_of_the_other() {
    with!(|t, region, cx| {
        let sizes: &[i64] = if cfg!(miri) {
            &[3, 34]
        } else {
            &[0, 1, 3, 20, 40, 300]
        };
        for &a in sizes {
            for &b in sizes {
                if cfg!(miri) && a == b {
                    continue;
                }
                // Keys from both sides of each other, half of them shared.
                let left = squares(&mut cx, t, (0..a).map(|i| i * 2));
                let right = (0..b).map(|i| (int(i * 3), int(-1)));
                let right = map_from_entries(&mut cx, &t.descs[t.int_int], right).unwrap();
                let before = (shown(&left), shown(&right));
                let m = map_merged(&mut cx, left.clone(), &right).unwrap();
                check_map(m.val()).unwrap();
                assert_eq!((shown(&left), shown(&right)), before);
                let mut want = std::collections::BTreeMap::new();
                want.extend((0..a).map(|i| (i * 2, i * i * 4)));
                want.extend((0..b).map(|i| (i * 3, -1)));
                let got: Vec<_> = MapRef::of(m.val()).unwrap().iter().collect();
                assert_eq!(got.len(), want.len());
                for ((k, v), (x, y)) in got.into_iter().zip(want) {
                    assert_eq!((show(k), show(v)), (x.to_string(), y.to_string()));
                }
                // In place where nobody else holds the first.
                let again = map_merged(&mut cx, left, &right).unwrap();
                assert!(equal(m.val(), again.val()));
            }
        }
        let m = squares(&mut cx, t, 0..5);
        let same = map_merged(&mut cx, m.clone(), &m).unwrap();
        assert!(same.val().ptr_eq(m.val()));
    });
}

/// Both ways of merging keep the key that was there, as replacing one entry
/// does.
#[test]
fn merging_keeps_the_keys_of_the_first() {
    with!(|t, region, cx| {
        for others in [1, 30] {
            let ours: Vec<_> = (0..30).map(|i| text(&mut cx, &format!("{i:02}"))).collect();
            let theirs: Vec<_> = (0..others)
                .map(|i| text(&mut cx, &format!("{i:02}")))
                .collect();
            let mut maps = [&ours, &theirs].map(|keys| {
                let entries: Vec<_> = keys
                    .iter()
                    .map(|k| (Value::Obj(k.clone()), int(keys.len() as i64)))
                    .collect();
                map_from_entries(&mut cx, &t.descs[t.str_int], entries).unwrap()
            });
            let [m, other] = &mut maps;
            MapMut::of(&cx, m).unwrap().merge(&mut cx, other).unwrap();
            let read = MapRef::of(m.val()).unwrap();
            for (i, (k, v)) in read.iter().enumerate() {
                assert!(k.as_obj().unwrap().ptr_eq(ours[i].val()));
                let theirs = (i as i64) < others;
                assert_eq!(show(v), if theirs { others } else { 30 }.to_string());
            }
        }
    });
}

/// §6.3(6), SFI-289: a list with -0 and one with +0 in its place are one key.
/// The one that the map has stays, whether its value is replaced or another
/// map is merged into it, entry by entry or side by side.
#[test]
fn an_entry_keeps_its_key_when_an_equal_one_comes() {
    with!(|t, region, cx| {
        let zero = |cx: &mut _, v: f64| Value::Obj(list(cx, t.floats, [float(v)]));
        for (stored, given) in [(0.0, -0.0), (-0.0, 0.0)] {
            // With 40 others, one entry is merged by itself.
            for others in [0, sized(40, 9)] {
                let desc = &t.descs[t.floats_int];
                let mut entries = vec![(zero(&mut cx, stored), int(1))];
                entries.extend((1..=others).map(|i| (zero(&mut cx, i as f64), int(0))));
                let m = map_from_entries(&mut cx, desc, entries).unwrap();
                let first = |m: &Owned<'_>, value: &str| {
                    let mut entries = MapRef::of(m.val()).unwrap().iter();
                    let (k, v) = entries.next().unwrap();
                    assert_eq!(entries.len(), others, "one key, not two");
                    let want = (format!("[{stored:?}]"), value.to_owned());
                    assert_eq!((show(k), show(v)), want);
                };
                first(&m, "1");
                let k = zero(&mut cx, given);
                first(&map_with(&mut cx, m.clone(), k, int(2)).unwrap(), "2");
                let entries = [(zero(&mut cx, given), int(3))];
                let other = map_from_entries(&mut cx, desc, entries).unwrap();
                first(&map_merged(&mut cx, m, &other).unwrap(), "3");
            }
        }
    });
}

/// A map of another type merges by its entries, never as it is: what they
/// go into stays a map of its own type, empty before or not. If one entry
/// does not fit, none is taken, those before it neither.
#[test]
fn a_merge_checks_a_map_of_another_type_entry_by_entry() {
    with!(|t, region, cx| {
        // Without entries, with few, and with so many more than the other
        // that its entries would go in one at a time.
        for n in [0, 1, sized(40, 24)] {
            let entries: Vec<_> = (0..n)
                .map(|i| {
                    let k = str_value(&mut cx, &format!("k{i:02}"));
                    (k, str_value(&mut cx, "old"))
                })
                .collect();
            let m = map_from_entries(&mut cx, &t.descs[t.str_str], entries).unwrap();
            let before = shown(&m);
            for fits in [true, false] {
                let last = if fits {
                    str_value(&mut cx, "new")
                } else {
                    Value::Null
                };
                let entries = [
                    (str_value(&mut cx, "a"), str_value(&mut cx, "new")),
                    (str_value(&mut cx, "b"), last),
                ];
                let desc = &t.descs[t.str_maybe_str];
                let other = map_from_entries(&mut cx, desc, entries).unwrap();
                // Once in a map that others hold too, and once in one that
                // nobody else does.
                let alone = make_unique(&mut cx, m.clone()).unwrap().into_owned();
                for mut m in [m.clone(), alone] {
                    let merged = MapMut::of(&cx, &mut m).unwrap().merge(&mut cx, &other);
                    assert_eq!(m.val().desc().id(), t.str_str);
                    check_map(m.val()).unwrap();
                    if fits {
                        assert_eq!(merged, Ok(()));
                        assert_eq!(m.val().aux() as usize, n + 2);
                        assert!(shown(&m).starts_with(r#"["a": "new", "b": "new""#));
                    } else {
                        let e = CollError::Write(WriteError::NotNullable);
                        assert_eq!(merged, Err(e));
                        assert_eq!(shown(&m), before);
                    }
                }
            }
        }
    });
}

#[test]
fn a_builder_takes_entries_in_any_order_and_one_in_ascending_order() {
    with!(|t, region, cx| {
        let ty = &t.descs[t.int_int];
        for &n in if cfg!(miri) {
            &[0, 34][..]
        } else {
            &[0, 1, 7, 32, 33, 1_000]
        } {
            for room in [0, n as usize] {
                if cfg!(miri) && room > 0 {
                    continue;
                }
                let mut any = MapBuilder::with_capacity(&mut cx, ty, room).unwrap();
                let mut ascending = AscendingBuilder::with_capacity(&mut cx, ty, room).unwrap();
                let allocated = region.stats().allocated;
                for i in 0..n {
                    any.push(&mut cx, int(i * 1_009 % n), int(1)).unwrap();
                    ascending.push(&mut cx, int(i), int(1)).unwrap();
                }
                if room > 0 {
                    assert_eq!(region.stats().allocated, allocated, "one block each");
                }
                let (a, b) = (any.finish(), ascending.finish());
                check_map(a.val()).unwrap();
                check_map(b.val()).unwrap();
                assert_eq!(a.val().aux() as i64, n);
                assert!(equal(a.val(), b.val()));
                assert_eq!(hash(a.val()), hash(b.val()));
            }
        }
    });
}

#[test]
fn the_ascending_builder_refuses_a_key_out_of_order_and_goes_on() {
    with!(|t, region, cx| {
        let mut b = AscendingBuilder::new(&mut cx, &t.descs[t.str_int]).unwrap();
        for i in 0..40 {
            let k = str_value(&mut cx, &format!("{i:02}"));
            b.push(&mut cx, k, int(i)).unwrap();
            for bad in [i, i - 1] {
                let k = str_value(&mut cx, &format!("{bad:02}"));
                let e = b.push(&mut cx, k, int(-1)).unwrap_err();
                assert_eq!(e, CollError::NotAscending);
                assert_eq!(e.kind(), FaultKind::Internal);
            }
        }
        let m = b.finish();
        assert_eq!(m.val().aux(), 40);
        check_map(m.val()).unwrap();
        // Dropped half way, a builder gives back everything.
        let mut b = AscendingBuilder::new(&mut cx, &t.descs[t.str_int]).unwrap();
        let k = str_value(&mut cx, "k");
        b.push(&mut cx, k, int(1)).unwrap();
        drop(b);
        // `null` comes first, and only once.
        let mut b = AscendingBuilder::new(&mut cx, &t.descs[t.maybe_str_int]).unwrap();
        b.push(&mut cx, Value::Null, int(0)).unwrap();
        let e = b.push(&mut cx, Value::Null, int(1)).unwrap_err();
        assert_eq!(e, CollError::NotAscending);
        let k = str_value(&mut cx, "");
        b.push(&mut cx, k, int(2)).unwrap();
        assert_eq!(shown(&b.finish()), r#"[null: 0, "": 2]"#);
    });
}

/// `group_by`: lists inside the builder's map that grow where they are.
#[test]
fn a_value_is_changed_where_it_is() {
    with!(|t, region, cx| {
        let mut b = MapBuilder::new(&mut cx, &t.descs[t.str_ints]).unwrap();
        for i in 0..sized(400, 90) as i64 {
            let k = str_value(&mut cx, &(i % 40).to_string());
            let mut m = b.as_mut();
            if let Some(v) = m.value_mut(&mut cx, item(&k)).unwrap() {
                ListMut::at(&cx, v).unwrap().push(&mut cx, int(i)).unwrap();
            } else {
                let one = ints(&mut cx, t, &[i]);
                m.insert(&mut cx, k, Value::Obj(one)).unwrap();
            }
        }
        let mut m = b.finish();
        check_map(m.val()).unwrap();
        let k = str_value(&mut cx, "7");
        let seven = map_get_owned(&m, item(&k)).unwrap().unwrap();
        assert!(show_value(&seven).starts_with("[7, 47, 87"));

        // m["7"][0] = 0, with the list and the map held elsewhere too.
        let kept = m.clone();
        let mut var = MapMut::of(&cx, &mut m).unwrap();
        let v = var.value_mut(&mut cx, item(&k)).unwrap().unwrap();
        ListMut::at(&cx, v)
            .unwrap()
            .set(&mut cx, 0, int(0))
            .unwrap();
        let now = map_get_owned(&m, item(&k)).unwrap().unwrap();
        assert!(show_value(&now).starts_with("[0, 47, 87"));
        assert!(show_value(&seven).starts_with("[7, 47, 87"));
        assert!(equal(
            map_get_owned(&kept, item(&k))
                .unwrap()
                .unwrap()
                .as_obj_val(),
            seven.as_obj_val()
        ));

        let mut var = MapMut::of(&cx, &mut m).unwrap();
        let absent = str_value(&mut cx, "absent");
        assert!(var.value_mut(&mut cx, item(&absent)).unwrap().is_none());
        // A scalar is assigned, not changed; and null holds nothing.
        let mut numbers = squares(&mut cx, t, [1]);
        let mut var = MapMut::of(&cx, &mut numbers).unwrap();
        let e = var.value_mut(&mut cx, key(1)).unwrap_err();
        assert_eq!(e, CollError::Write(WriteError::WrongKind));
        let entries = [(int(1), Value::Null)];
        let mut points = map_from_entries(&mut cx, &t.descs[t.int_point], entries).unwrap();
        let mut var = MapMut::of(&cx, &mut points).unwrap();
        assert_eq!(var.value_mut(&mut cx, key(1)).unwrap_err(), CollError::Null);
    });
}

trait AsObjVal {
    fn as_obj_val(&self) -> ryo_rt::abi::Val<'_>;
}

impl AsObjVal for Value<'_> {
    fn as_obj_val(&self) -> ryo_rt::abi::Val<'_> {
        item(self).as_obj().unwrap()
    }
}

struct Quiet;

impl Resource for Quiet {
    fn close(self: Box<Self>) {}
}

/// Records, lists, maps, functions, one that holds a handle among them, and
/// handles; and nullable each. (Handles as such: `coll_handles.rs`.)
#[test]
fn any_type_is_a_value_of_a_map() {
    let mut b = Build::new();
    let ints = b.list(INT);
    let floats = b.list(FLOAT);
    let strs = b.list(STR);
    let point = b.b.add(
        "Point",
        Kind::Record {
            fields: [
                ryo_rt::desc::FieldDecl::new("x", INT),
                ryo_rt::desc::FieldDecl::new("tags", TyRef::nullable(strs)),
            ]
            .into(),
            row_of: None,
        },
    );
    let inner = b.map(STR, INT);
    let function = b.b.add(
        "() -> int",
        Kind::Function {
            params: [].into(),
            result: ryo_rt::desc::Ret::Value(INT),
        },
    );
    let lambda = b.b.add(
        "a lambda",
        Kind::Closure {
            function,
            captures: [ryo_rt::desc::FieldDecl::new("n", STR)].into(),
        },
    );
    let socket = b.b.add(
        "Socket",
        Kind::Opaque {
            class: ryo_rt::desc::OpaqueClass::Handle,
        },
    );
    let holds_socket = b.b.add(
        "a lambda with a socket",
        Kind::Closure {
            function,
            captures: [ryo_rt::desc::FieldDecl::new("s", TyRef::of(socket))].into(),
        },
    );
    let kinds = [
        (ints, ints),
        (floats, floats),
        (strs, strs),
        (point, point),
        (inner, inner),
        (function, lambda),
        (function, holds_socket),
        (socket, socket),
    ];
    let maps: Vec<_> = kinds
        .into_iter()
        .flat_map(|(ty, made)| [(TyRef::of(ty), made), (TyRef::nullable(ty), made)])
        .map(|(ty, made)| (ty, made, b.map(INT, ty)))
        .collect();
    let descs = b.b.build().unwrap();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let handles = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    for (ty, made, map) in maps {
        let mut held = Vec::new();
        let mut b = MapBuilder::new(&mut cx, &descs[map]).unwrap();
        for i in 0..sized(40, 4) as i64 {
            let v = if ty.nullable && i % 4 == 0 {
                Value::Null
            } else if made == socket {
                Value::Obj(new_object(&handles, &descs[socket], Box::new(Quiet)).unwrap())
            } else if made == holds_socket {
                let socket = new_object(&handles, &descs[socket], Box::new(Quiet)).unwrap();
                let mut f = NewObj::closure(&mut cx, &descs[made], 0).unwrap();
                f.set(0, socket).unwrap();
                Value::Obj(f.finish().unwrap())
            } else {
                sample(&mut cx, made, i as u64)
            };
            held.push(item(&v).as_obj().map(|o| o.as_ptr()));
            b.push(&mut cx, int(i), v).unwrap();
        }
        let m = b.finish();
        check_map(m.val()).unwrap();
        let read = MapRef::of(m.val()).unwrap();
        for (i, at) in held.into_iter().enumerate() {
            let v = read.get(key(i as i64)).unwrap().unwrap();
            assert_eq!(v.as_obj().map(|o| o.as_ptr()), at, "the very value");
        }
        let v = map_get_owned(&m, key(3)).unwrap().unwrap();
        drop(m);
        assert_eq!(v.as_obj_val().count(), 1, "outlives the map");
        let open = usize::from([holds_socket, socket].contains(&made));
        assert_eq!(region.stats().handles, open, "the other handles are closed");
    }
    assert_eq!(region.stats().live(), 0);
    assert_eq!(region.stats().handles, 0);
}

/// §6.3(2), (4): neither the order of building nor what has come and gone
/// tells two maps apart, nor the form of the block.
#[test]
fn equal_maps_compare_equal_and_hash_alike_however_they_were_built() {
    with!(|t, region, cx| {
        let ty = &t.descs[t.str_int];
        let more = sized(50, 2) as i64;
        for n in [0, 1, 6, 32, 33, 90] {
            if cfg!(miri) && n != 33 {
                continue;
            }
            let entry = |cx: &mut _, i: i64| (str_value(cx, &format!("k{i}")), int(i));
            let forward: Vec<_> = (0..n).map(|i| entry(&mut cx, i)).collect();
            let back: Vec<_> = (0..n).rev().map(|i| entry(&mut cx, i)).collect();
            let a = map_from_entries(&mut cx, ty, forward).unwrap();
            let b = map_from_entries(&mut cx, ty, back).unwrap();
            // Large while it grew, and with room for many more.
            let mut c = MapBuilder::with_capacity(&mut cx, ty, sized(200, 60)).unwrap();
            for i in (0..n + more).map(|i| (i * 1_009) % (n + more)) {
                let (k, _) = entry(&mut cx, i);
                c.push(&mut cx, k, int(-i)).unwrap();
            }
            let mut c = c.finish();
            let mut var = MapMut::of(&cx, &mut c).unwrap();
            for i in 0..n + more {
                let (k, v) = entry(&mut cx, i);
                if i < n {
                    var.insert(&mut cx, k, v).unwrap();
                } else {
                    var.remove(&mut cx, item(&k)).unwrap();
                }
            }
            check_map(c.val()).unwrap();
            let pairs = [(&a, &b), (&a, &c), (&c, &b), (&a, &a)];
            for (x, y) in pairs.into_iter().take(sized(4, 2)) {
                assert!(equal(x.val(), y.val()));
                assert_eq!(hash(x.val()), hash(y.val()));
                assert_eq!(shown(x), shown(y));
            }
            // Another value, another key, one entry more or less.
            let (k, _) = entry(&mut cx, n / 2);
            let v = map_with(&mut cx, a.clone(), k, int(-1)).unwrap();
            let (extra, _) = entry(&mut cx, n);
            let longer = map_with(&mut cx, a.clone(), extra, int(0)).unwrap();
            assert!(!equal(a.val(), v.val()) && !equal(a.val(), longer.val()));
            if n > 0 {
                let (k, _) = entry(&mut cx, 0);
                let less = map_without(&mut cx, a.clone(), item(&k)).unwrap();
                assert!(!equal(a.val(), less.val()));
                let z = str_value(&mut cx, "z");
                let other = map_with(&mut cx, less, z, int(0));
                assert!(!equal(a.val(), other.unwrap().val()));
            }
        }
        // Maps are values of maps, and compared as deep.
        let build = |cx: &mut _, order: [i64; 3]| {
            let entries = order.map(|i| {
                let mut inner = [("x", i), ("y", 0)];
                if i % 2 == 0 {
                    inner.reverse();
                }
                (
                    str_value(cx, &i.to_string()),
                    Value::Obj(prices(cx, t, &inner)),
                )
            });
            map_from_entries(cx, &t.descs[t.str_map], entries).unwrap()
        };
        let (a, b) = (build(&mut cx, [1, 2, 3]), build(&mut cx, [3, 1, 2]));
        assert!(equal(a.val(), b.val()));
        assert_eq!(hash(a.val()), hash(b.val()));
    });
}

/// §5.3(2): only the functions here make a map, and only for a descriptor
/// that says so.
#[test]
fn a_descriptor_that_is_no_map_of_this_module_is_refused() {
    let mut b = DescBuilder::new();
    let map = Kind::Map {
        key: STR,
        value: INT,
    };
    let bare = b.add("map<str, int>", map);
    let descs = b.build().unwrap();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let e = map_empty(&mut cx, &descs[bare]).unwrap_err();
    assert_eq!(e, CollError::NoHooks);
    assert!(MapBuilder::new(&mut cx, &descs[bare]).is_err());
    assert!(AscendingBuilder::new(&mut cx, &descs[bare]).is_err());
    // An object that stands in for a map in older tests has no body to read.
    let mut bodies = cmp::testing::TestBodies::new();
    let mut stand_in = bodies.map(&mut cx, &descs[bare], vec![]).unwrap();
    assert_eq!(MapRef::of(stand_in.val()).unwrap_err(), CollError::NoHooks);
    assert_eq!(
        MapMut::of(&cx, &mut stand_in).unwrap_err(),
        CollError::NoHooks
    );
    let mut start = cmp::MapCursor::START;
    assert!(map_entry_owned(&stand_in, &mut start).is_none());

    let (t, other) = (types(), new_types());
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let wrong = CollError::Write(WriteError::WrongBody);
    assert_eq!(map_empty(&mut cx, &t.descs[t.ints]).unwrap_err(), wrong);
    let xs = ints(&mut cx, t, &[1]);
    assert_eq!(MapRef::of(xs.val()).unwrap_err(), wrong);
    assert!(ryo_rt::coll::MapIter::new(xs).is_err());
    let foreign = CollError::Copy(CopyError::ForeignTable);
    let e = map_empty(&mut cx, &other.descs[other.str_int]).unwrap_err();
    assert_eq!(e, foreign);
}

#[test]
fn a_part_of_another_type_is_refused_and_given_back() {
    with!(|t, region, cx| {
        for n in [1, 40] {
            let entries: Vec<_> = (0..n).map(|i| (i.to_string(), i)).collect();
            let entries: Vec<_> = entries.iter().map(|(k, v)| (k.as_str(), *v)).collect();
            let mut m = prices(&mut cx, t, &entries);
            let before = shown(&m);
            let write = |e| CollError::Write(e);
            let k = str_value(&mut cx, "k");
            let mut var = MapMut::of(&cx, &mut m).unwrap();
            let e = var.insert(&mut cx, int(1), int(1)).unwrap_err();
            assert_eq!(e, write(WriteError::WrongKind));
            let e = var.insert(&mut cx, Value::Null, int(1)).unwrap_err();
            assert_eq!(e, write(WriteError::NotNullable));
            let e = var.insert(&mut cx, k, Value::Null).unwrap_err();
            assert_eq!(e, write(WriteError::NotNullable));
            let k = str_value(&mut cx, "k");
            let e = var.insert(&mut cx, k, Value::Void).unwrap_err();
            assert_eq!(e, write(WriteError::NoValue));
            assert_eq!(
                var.remove(&mut cx, key(1)).unwrap_err(),
                write(WriteError::WrongKind)
            );
            assert_eq!(
                var.read().get(key(1)).unwrap_err(),
                write(WriteError::WrongKind)
            );
            let e = var.read().has(Item::Null).unwrap_err();
            assert_eq!(e, write(WriteError::NotNullable));
            assert_eq!(shown(&m), before);
        }
        // An entry of the other map that does not fit refuses the merge.
        let mut m = prices(&mut cx, t, &[("a", 1)]);
        let entries = [(Value::Null, int(1))];
        let other = map_from_entries(&mut cx, &t.descs[t.maybe_str_int], entries).unwrap();
        let e = MapMut::of(&cx, &mut m).unwrap().merge(&mut cx, &other);
        assert_eq!(e, Err(CollError::Write(WriteError::NotNullable)));
        assert_eq!(shown(&m), r#"["a": 1]"#);
    });
}

#[test]
fn a_map_past_the_limit_is_refused_before_memory_is_taken() {
    with!(|t, region, cx| {
        let mut m = squares(&mut cx, t, 0..3);
        let before = region.stats();
        let max = MAX_LEN as usize;
        for cap in [max + 1, usize::MAX] {
            for ty in [t.str_str, t.str_int, t.int_int, t.int_maybe_int] {
                let e = MapBuilder::with_capacity(&mut cx, &t.descs[ty], cap).unwrap_err();
                assert_eq!(e, CollError::TooLong);
                assert_eq!(e.kind(), FaultKind::Overflow);
                assert!(AscendingBuilder::with_capacity(&mut cx, &t.descs[ty], cap).is_err());
            }
        }
        let mut var = MapMut::of(&cx, &mut m).unwrap();
        for more in [max - 2, max, usize::MAX] {
            assert_eq!(var.reserve(&mut cx, more), Err(CollError::TooLong));
        }
        assert_eq!(region.stats(), before);
    });
}

/// What a small map takes, in one block with room for its entries.
#[test]
fn a_small_map_is_small() {
    with!(|t, region, cx| {
        for ty in [t.str_int, t.str_str] {
            for (n, bytes) in [(0, 24), (1, 40), (4, 88), (16, 280), (32, 536)] {
                let b = MapBuilder::with_capacity(&mut cx, &t.descs[ty], n).unwrap();
                let block = map_block(b.finish().val()).unwrap();
                assert_eq!(
                    (block.capacity, block.bytes, block.indexed),
                    (n, bytes, false)
                );
            }
        }
        // One that grows by itself doubles, and one that shrinks gives back.
        let mut m = map_empty(&mut cx, &t.descs[t.int_int]).unwrap();
        let mut caps = vec![0];
        let mut var = MapMut::of(&cx, &mut m).unwrap();
        for i in 0..100 {
            var.insert(&mut cx, int(i), int(i)).unwrap();
            let cap = map_block(var.read().val()).unwrap().capacity;
            if caps.last() != Some(&cap) {
                caps.push(cap);
            }
        }
        assert_eq!(caps, [0, 4, 8, 16, 32, 64, 128]);
        for i in 0..95 {
            var.remove(&mut cx, key(i)).unwrap();
        }
        assert!(map_block(var.read().val()).unwrap().capacity <= 32);
        assert_eq!(shown(&m), "[95: 95, 96: 96, 97: 97, 98: 98, 99: 99]");
        check_map(m.val()).unwrap();
    });
}

/// Leaves that lose most of their entries stay as they are, so a tree can
/// use up its nodes before the map its room. It is then packed anew, once,
/// in a block of the same size.
#[test]
fn a_sparse_tree_is_packed_anew() {
    with!(|t, region, cx| {
        let cap = sized(4_096, 72) as i64;
        let ty = &t.descs[t.int_int];
        let mut b = AscendingBuilder::with_capacity(&mut cx, ty, cap as usize).unwrap();
        let far = 1 << 40;
        for i in 0..cap {
            b.push(&mut cx, int(far + i), int(i)).unwrap();
        }
        let mut m = b.finish();
        let block = map_block(m.val()).unwrap();
        let allocated = region.stats().allocated;
        let mut var = MapMut::of(&cx, &mut m).unwrap();
        for i in (0..cap).filter(|i| i % 3 != 0) {
            var.remove(&mut cx, key(far + i)).unwrap();
        }
        let left = var.len() as i64;
        for i in 0..cap - left {
            var.insert(&mut cx, int(i * 1_009 % cap), int(i)).unwrap();
            if i % 32 == 0 {
                check_map(var.read().val()).unwrap();
            }
        }
        check_map(var.read().val()).unwrap();
        assert_eq!(var.len() as i64, cap);
        assert_eq!(map_block(var.read().val()).unwrap(), block);
        assert_eq!(region.stats().allocated, allocated + 1);
    });
}

/// A record that holds a map in a field: the path of `cart.prices[k] = v`.
#[test]
fn a_map_in_a_field_is_changed_through_its_holder() {
    with!(|t, region, cx| {
        let inside = prices(&mut cx, t, &[("a", 1)]);
        let mut b = NewObj::fields(&mut cx, &t.descs[t.holder]).unwrap();
        b.set(0, ints(&mut cx, t, &[])).unwrap();
        b.set(1, inside.clone()).unwrap();
        b.set(2, list(&mut cx, t.maps, [])).unwrap();
        let mut holder = ryo_rt::rc::make_unique(&mut cx, b.finish().unwrap()).unwrap();
        let k = str_value(&mut cx, "b");
        let mut access = holder.as_mut();
        let field = access.field_mut(&mut cx, 1).unwrap();
        MapMut::at(&cx, field)
            .unwrap()
            .insert(&mut cx, k, int(2))
            .unwrap();
        assert_eq!(show(holder.val().field(1).unwrap()), r#"["a": 1, "b": 2]"#);
        assert_eq!(shown(&inside), r#"["a": 1]"#);
    });
}

/// The key type of a map descriptor is checked when the table is built.
#[test]
fn a_key_type_without_an_order_makes_no_table() {
    for key in [DescId::JSON, DescId::SECRET] {
        let mut b = Build::new();
        b.map(TyRef::of(key), INT);
        assert!(b.b.build().is_err());
    }
}
