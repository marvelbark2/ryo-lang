//! Lists: what a program may ask of one (§5.3(1), §7.4, §7.6(4), Annex B.1),
//! the faults, and that no change reaches another holder (§6.2).

mod coll_support;

use coll_support::*;
use core::cmp::Ordering;
use ryo_rt::abi::{FaultKind, Item, NativeCx, NewObj, Owned, Value, WriteError};
use ryo_rt::coll::testing::check_list;
use ryo_rt::coll::{
    CollError, ListMut, RangeEnd, bounds, list_contains, list_get, list_get_owned, list_position,
    list_slice, list_with_capacity,
};
use ryo_rt::layout::{MAX_LEN, Scalar};
use ryo_rt::rc::{CopyError, make_unique};
use ryo_rt::region::{Region, RegionHost};

fn index_error(index: i64, len: usize) -> CollError {
    CollError::Index { index, len }
}

#[test]
fn a_list_keeps_its_elements_in_order_at_every_width() {
    with!(|t, region, cx| {
        for ty in [
            t.ints,
            t.maybe_ints,
            t.strs,
            t.maybe_strs,
            t.floats,
            t.bools,
            t.dates,
            t.decimals,
            t.maybe_bools,
            t.colors,
            t.points,
            t.lists,
            t.maps,
        ] {
            let desc = &t.descs[ty];
            let ryo_rt::desc::Kind::List { elem } = desc.kind() else {
                unreachable!()
            };
            // Past a word of the bitmap, where there is one.
            let n = sized(140, if ty == t.maybe_bools { 66 } else { 3 }) as u64;
            let make = |cx: &mut _, i: u64| {
                if elem.nullable && i.is_multiple_of(3) {
                    Value::Null
                } else {
                    sample(cx, elem.desc, i)
                }
            };
            let values: Vec<_> = (0..n).map(|i| make(&mut cx, i)).collect();
            let xs = list(&mut cx, ty, values);
            assert_eq!(xs.val().list_len(), Some(n as usize));
            for i in 0..n {
                let want = make(&mut cx, i);
                let got = list_get(xs.val(), i as i64).unwrap();
                assert_eq!(show(got), show_value(&want), "{} at {i}", desc.name());
            }
        }
    });
}

#[test]
fn an_index_outside_a_list_is_the_fault_index() {
    with!(|t, region, cx| {
        let empty = ints(&mut cx, t, &[]);
        let three = ints(&mut cx, t, &[7, 8, 9]);
        for (xs, len) in [(&empty, 0), (&three, 3)] {
            for i in [-1, -3, len, len + 1, i64::MIN, i64::MAX, 1 << 32] {
                let e = list_get(xs.val(), i).unwrap_err();
                assert_eq!(e, index_error(i, len as usize));
                assert_eq!(e.kind(), FaultKind::Index);
                assert_eq!(e.kind().name(), "index");
                assert_eq!(e.fault().kind, FaultKind::Index);
                assert_eq!(list_get_owned(xs, i).unwrap_err(), e);
            }
        }
        for (i, want) in [(0, 7), (1, 8), (2, 9)] {
            assert_eq!(show(list_get(three.val(), i).unwrap()), want.to_string());
        }
    });
}

/// What a report shows: the index or the range as the program wrote it, then
/// the length, neither in the other's place.
#[test]
fn a_fault_says_what_was_asked_of_how_many() {
    with!(|t, region, cx| {
        let xs = ints(&mut cx, t, &[7, 8, 9]);
        let said = |e: CollError, message: &str| {
            assert_eq!(e.fault().message, message);
            assert_eq!(e.to_string(), format!("index: {message}"));
        };
        said(
            list_get(xs.val(), 12).unwrap_err(),
            "index 12 is out of range for 3 elements",
        );
        for (from, to, end, written) in [
            (-2, 1, RangeEnd::Included, "-2..1"),
            (1, 12, RangeEnd::Included, "1..12"),
            (4, 5, RangeEnd::Excluded, "4..<5"),
        ] {
            said(
                list_slice(&mut cx, &xs, from, to, end).unwrap_err(),
                &format!("the range {written} is out of range for 3 elements"),
            );
        }
    });
}

#[test]
fn an_owned_element_outlives_its_list() {
    with!(|t, region, cx| {
        let xs = strs(&mut cx, t, &["a", "b"]);
        let b = list_get_owned(&xs, 1).unwrap();
        drop(xs);
        assert_eq!(show_value(&b), r#""b""#);
    });
}

/// The rule of §7.6(4) as it stands there, in numbers that cannot overflow.
fn allowed(from: i64, to: i64, end: RangeEnd, len: usize) -> Option<(usize, usize)> {
    let (a, b) = (i128::from(from), i128::from(to));
    let e = match end {
        RangeEnd::Included => b + 1,
        RangeEnd::Excluded => b,
    };
    (0 <= a && a <= e && e <= len as i128).then_some((a as usize, e as usize))
}

const ENDS: [RangeEnd; 2] = [RangeEnd::Included, RangeEnd::Excluded];

#[test]
fn the_bounds_of_a_range_follow_the_rule_at_the_extremes_too() {
    let near = -3..8_i64;
    let far = [i64::MIN, i64::MIN + 1, i64::MAX - 1, i64::MAX];
    let points: Vec<i64> = near.chain(far).collect();
    for len in 0..6 {
        for &from in &points {
            for &to in &points {
                for end in ENDS {
                    let got = bounds(from, to, end, len);
                    match allowed(from, to, end, len) {
                        Some((a, e)) => assert_eq!(got, Ok(a..e), "{from}{end}{to} of {len}"),
                        None => {
                            let e = got.unwrap_err();
                            assert_eq!(e, CollError::Range { from, to, end, len });
                            assert_eq!(e.kind(), FaultKind::Index);
                        }
                    }
                }
            }
        }
    }
    // An empty range may lie at the end, and nowhere beyond it.
    assert_eq!(bounds(3, 2, RangeEnd::Included, 3), Ok(3..3));
    assert_eq!(bounds(3, 3, RangeEnd::Excluded, 3), Ok(3..3));
    assert!(bounds(4, 4, RangeEnd::Excluded, 3).is_err());
    assert!(bounds(2, 1, RangeEnd::Excluded, 3).is_err());
    assert!(bounds(0, -1, RangeEnd::Included, 0).is_ok());
}

#[test]
fn a_sub_list_has_the_elements_named_at_every_width() {
    with!(|t, region, cx| {
        for ty in [
            t.ints,
            t.maybe_ints,
            t.maybe_strs,
            t.bools,
            t.maybe_bools,
            t.points,
        ] {
            let ryo_rt::desc::Kind::List { elem } = t.descs[ty].kind() else {
                unreachable!()
            };
            // Past the first word of the bitmap.
            let long = sized(70, if ty == t.maybe_ints { 66 } else { 3 });
            for len in [0, 1, 5, long] {
                if cfg!(miri) && [1, 5].contains(&len) {
                    continue;
                }
                let values: Vec<_> = (0..len as u64)
                    .map(|i| {
                        if elem.nullable && i % 3 == 1 {
                            Value::Null
                        } else {
                            sample(&mut cx, elem.desc, i)
                        }
                    })
                    .collect();
                let all: Vec<String> = values.iter().map(show_value).collect();
                let xs = list(&mut cx, ty, values);
                let step = if len > 8 { sized(9, 33) } else { 1 };
                for from in (-1..=len as i64 + 1).step_by(step) {
                    for to in (-2..=len as i64 + 1).step_by(step) {
                        for end in ENDS {
                            if cfg!(miri) && len > 8 && end == RangeEnd::Included {
                                continue;
                            }
                            let got = list_slice(&mut cx, &xs, from, to, end);
                            let Some((a, e)) = allowed(from, to, end, len) else {
                                let error = CollError::Range { from, to, end, len };
                                assert_eq!(got.unwrap_err(), error);
                                continue;
                            };
                            let got = got.unwrap();
                            assert_eq!(shown(&got), format!("[{}]", all[a..e].join(", ")));
                            check_list(got.val()).unwrap();
                        }
                    }
                }
            }
        }
    });
}

#[test]
fn a_sub_list_is_a_list_of_its_own() {
    with!(|t, region, cx| {
        let mut xs = strs(&mut cx, t, &["a", "b", "c", "d"]);
        let mut part = list_slice(&mut cx, &xs, 1, 2, RangeEnd::Included).unwrap();
        // Neither sees a change of the other.
        let w = str_value(&mut cx, "w");
        ListMut::of(&cx, &mut xs)
            .unwrap()
            .set(&mut cx, 1, w)
            .unwrap();
        let z = str_value(&mut cx, "z");
        ListMut::of(&cx, &mut part)
            .unwrap()
            .push(&mut cx, z)
            .unwrap();
        assert_eq!(shown(&xs), r#"["a", "w", "c", "d"]"#);
        assert_eq!(shown(&part), r#"["b", "c", "z"]"#);

        // The whole list is another count of the same one.
        let allocated = region.stats().allocated;
        for (to, end) in [(3, RangeEnd::Included), (4, RangeEnd::Excluded)] {
            let whole = list_slice(&mut cx, &xs, 0, to, end).unwrap();
            assert!(whole.val().ptr_eq(xs.val()));
        }
        assert_eq!(region.stats().allocated, allocated);
        assert_eq!(xs.val().count(), 1);
    });
}

#[test]
fn an_element_is_replaced_in_place() {
    with!(|t, region, cx| {
        let mut xs = strs(&mut cx, t, &["a", "b", "c"]);
        let allocated = region.stats().allocated;
        let v = str_value(&mut cx, "B");
        let old = ListMut::of(&cx, &mut xs)
            .unwrap()
            .set(&mut cx, 1, v)
            .unwrap();
        assert_eq!(show_value(&old), r#""b""#);
        assert_eq!(shown(&xs), r#"["a", "B", "c"]"#);
        assert_eq!(region.stats().allocated, allocated + 1, "the text alone");
        for i in [-1, 3, i64::MIN, i64::MAX] {
            let v = str_value(&mut cx, "no");
            let e = ListMut::of(&cx, &mut xs).unwrap().set(&mut cx, i, v);
            assert_eq!(e.unwrap_err(), index_error(i, 3), "the element must exist");
        }
        assert_eq!(shown(&xs), r#"["a", "B", "c"]"#);
    });
}

/// The greater of two `int`s first.
fn downwards<'r>(
    _: &mut NativeCx<'_, 'r>,
    a: Item<'_>,
    b: Item<'_>,
) -> Result<Ordering, CollError> {
    match (a, b) {
        (Item::Scalar(Scalar::Int(a)), Item::Scalar(Scalar::Int(b))) => Ok(b.cmp(&a)),
        _ => panic!("ints only"),
    }
}

#[test]
fn a_shared_list_is_copied_once_and_only_when_it_changes() {
    with!(|t, region, cx| {
        type Change = for<'a, 'b, 'r> fn(&mut ListMut<'a, 'r>, &mut NativeCx<'b, 'r>);
        let changes: [(&str, &str, Change); 9] = [
            ("set", "[1, 20, 3]", |m, cx| {
                drop(m.set(cx, 1, int(20)).unwrap())
            }),
            ("push", "[1, 2, 3, 4]", |m, cx| m.push(cx, int(4)).unwrap()),
            ("insert", "[0, 1, 2, 3]", |m, cx| {
                m.insert(cx, 0, int(0)).unwrap()
            }),
            ("remove_at", "[1, 3]", |m, cx| {
                drop(m.remove_at(cx, 1).unwrap())
            }),
            ("pop", "[1, 2]", |m, cx| drop(m.pop(cx).unwrap())),
            ("clear", "[]", |m, cx| m.clear(cx).unwrap()),
            ("reverse", "[3, 2, 1]", |m, cx| m.reverse(cx).unwrap()),
            ("sort_by", "[3, 2, 1]", |m, cx| {
                m.sort_by(cx, downwards).unwrap()
            }),
            ("reserve", "[1, 2, 3]", |m, cx| m.reserve(cx, 40).unwrap()),
        ];
        for (name, want, change) in changes {
            let mut xs = ints(&mut cx, t, &[1, 2, 3]);
            let kept = xs.clone();
            let allocated = region.stats().allocated;
            let mut m = ListMut::of(&cx, &mut xs).unwrap();
            change(&mut m, &mut cx);
            assert_eq!(region.stats().allocated, allocated + 1, "{name}");
            assert_eq!(shown(&xs), want, "{name}");
            assert_eq!(shown(&kept), "[1, 2, 3]", "{name}");
            assert_eq!((xs.val().count(), kept.val().count()), (1, 1), "{name}");
            check_list(xs.val()).unwrap();
            // Held once now: the same list goes on changing.
            let at = xs.val().as_ptr();
            let mut m = ListMut::of(&cx, &mut xs).unwrap();
            m.reserve(&mut cx, 0).unwrap();
            assert_eq!(xs.val().as_ptr(), at);
        }
        // What changes nothing copies nothing.
        let mut xs = ints(&mut cx, t, &[]);
        let kept = xs.clone();
        let mut m = ListMut::of(&cx, &mut xs).unwrap();
        assert!(m.pop(&mut cx).unwrap().is_none());
        m.clear(&mut cx).unwrap();
        m.sort(&mut cx).unwrap();
        m.reverse(&mut cx).unwrap();
        m.extend(&mut cx, &kept).unwrap();
        assert!(m.remove_at(&mut cx, 0).is_err());
        assert!(xs.val().ptr_eq(kept.val()));
        // Nor does a sort of what is in order, by its keys or by a function.
        let mut xs = ints(&mut cx, t, &[1, 2, 2, 3]);
        let kept = xs.clone();
        let allocated = region.stats().allocated;
        let mut m = ListMut::of(&cx, &mut xs).unwrap();
        m.sort(&mut cx).unwrap();
        m.sort_by::<CollError>(&mut cx, |_, _, _| Ok(Ordering::Equal))
            .unwrap();
        assert_eq!(region.stats().allocated, allocated);
        assert!(xs.val().ptr_eq(kept.val()));
    });
}

#[test]
fn insert_and_remove_at_know_their_places() {
    with!(|t, region, cx| {
        for ty in [t.maybe_ints, t.maybe_strs] {
            for len in [0_i64, 1, 3, 65] {
                if cfg!(miri) && (len == 1 || len == 65 && ty != t.maybe_ints) {
                    continue;
                }
                let value = |cx: &mut _, i: i64| match i % 4 {
                    1 => Value::Null,
                    _ if ty == t.maybe_ints => int(i),
                    _ => str_value(cx, &i.to_string()),
                };
                let values: Vec<_> = (0..len).map(|i| value(&mut cx, i)).collect();
                let all: Vec<String> = values.iter().map(show_value).collect();
                let whole = list(&mut cx, ty, values);
                for i in -2..=len + 2 {
                    if cfg!(miri) && (i > len || len > 8 && i != 0) {
                        continue;
                    }
                    if len > 8 && i % sized(7, 64) as i64 != 0 && i < len - 1 {
                        continue;
                    }
                    let mut xs = whole.clone();
                    let new = value(&mut cx, 1_000 + i.abs());
                    let mut want = all.clone();
                    let shown_new = show_value(&new);
                    let r = ListMut::of(&cx, &mut xs).unwrap().insert(&mut cx, i, new);
                    if (0..=len).contains(&i) {
                        r.unwrap();
                        want.insert(i as usize, shown_new);
                    } else {
                        assert_eq!(r.unwrap_err(), index_error(i, len as usize));
                    }
                    assert_eq!(shown(&xs), format!("[{}]", want.join(", ")));
                    check_list(xs.val()).unwrap();

                    let mut xs = whole.clone();
                    let mut want = all.clone();
                    let r = ListMut::of(&cx, &mut xs).unwrap().remove_at(&mut cx, i);
                    if (0..len).contains(&i) {
                        assert_eq!(show_value(&r.unwrap()), want.remove(i as usize));
                    } else {
                        assert_eq!(r.unwrap_err(), index_error(i, len as usize));
                    }
                    assert_eq!(shown(&xs), format!("[{}]", want.join(", ")));
                    check_list(xs.val()).unwrap();
                    assert_eq!(shown(&whole), format!("[{}]", all.join(", ")));
                }
            }
        }
    });
}

#[test]
fn pop_tells_an_empty_list_from_a_null_element() {
    with!(|t, region, cx| {
        let mut xs = list(&mut cx, t.maybe_ints, [int(1), Value::Null]);
        let mut m = ListMut::of(&cx, &mut xs).unwrap();
        assert!(matches!(m.pop(&mut cx), Ok(Some(Value::Null))));
        assert!(matches!(
            m.pop(&mut cx),
            Ok(Some(Value::Scalar(Scalar::Int(1))))
        ));
        assert!(matches!(m.pop(&mut cx), Ok(None)));
        assert!(m.is_empty());
        check_list(xs.val()).unwrap();
    });
}

#[test]
fn extend_takes_any_list_of_its_elements() {
    with!(|t, region, cx| {
        for ty in [t.strs, t.maybe_strs] {
            let some = |cx: &mut _, from: usize, n: usize| -> Vec<Value<'_>> {
                (from..from + n)
                    .map(|i| str_value(cx, &i.to_string()))
                    .collect()
            };
            let a = some(&mut cx, 0, 3);
            let mut xs = list(&mut cx, ty, a);
            let b = some(&mut cx, 3, 2);
            let ys = list(&mut cx, ty, b);
            ListMut::of(&cx, &mut xs)
                .unwrap()
                .extend(&mut cx, &ys)
                .unwrap();
            assert_eq!(shown(&xs), r#"["0", "1", "2", "3", "4"]"#);
            assert_eq!(shown(&ys), r#"["3", "4"]"#);
            // The list itself.
            let same = xs.clone();
            let mut m = ListMut::of(&cx, &mut xs).unwrap();
            m.extend(&mut cx, &same).unwrap();
            assert_eq!(m.len(), 10);
            assert_eq!(same.val().list_len(), Some(5));
            check_list(xs.val()).unwrap();
        }

        // `[str]` into `[str?]`, whose elements fit: the compiler converts,
        // and a caller that did not is served all the same.
        let ys = strs(&mut cx, t, &["y"]);
        let mut xs = list(&mut cx, t.maybe_strs, [Value::Null]);
        ListMut::of(&cx, &mut xs)
            .unwrap()
            .extend(&mut cx, &ys)
            .unwrap();
        assert_eq!(shown(&xs), r#"[null, "y"]"#);

        // The other way round a null refuses all.
        let mut into = strs(&mut cx, t, &["a"]);
        xs = list_slice(&mut cx, &xs, 0, 1, RangeEnd::Included).unwrap();
        let last = list(
            &mut cx,
            t.maybe_strs,
            [Value::Obj(ys.own_elem(0).unwrap()), Value::Null],
        );
        for bad in [&xs, &last] {
            let e = ListMut::of(&cx, &mut into).unwrap().extend(&mut cx, bad);
            assert_eq!(e.unwrap_err(), CollError::Write(WriteError::NotNullable));
        }
        assert_eq!(shown(&into), r#"["a"]"#);
        let numbers = ints(&mut cx, t, &[1]);
        let e = ListMut::of(&cx, &mut into)
            .unwrap()
            .extend(&mut cx, &numbers);
        assert_eq!(e.unwrap_err(), CollError::Write(WriteError::WrongKind));
    });
}

#[test]
fn sort_is_stable_puts_null_first_and_nan_last() {
    with!(|t, region, cx| {
        let mut xs = list(
            &mut cx,
            t.maybe_ints,
            [int(3), Value::Null, int(-1), int(3), Value::Null],
        );
        ListMut::of(&cx, &mut xs).unwrap().sort(&mut cx).unwrap();
        assert_eq!(shown(&xs), "[null, null, -1, 3, 3]");
        check_list(xs.val()).unwrap();

        let values = [f64::NAN, 1.0, f64::INFINITY, f64::NEG_INFINITY, -2.0].map(float);
        let mut xs = list(&mut cx, t.floats, values);
        ListMut::of(&cx, &mut xs).unwrap().sort(&mut cx).unwrap();
        assert_eq!(shown(&xs), "[-inf, -2.0, 1.0, inf, NaN]");

        // Equal by the order given, and still told apart.
        let mut xs = strs(&mut cx, t, &["bb", "a", "cc", "d", "ee"]);
        let by_len = |a: Item<'_>, b: Item<'_>| {
            let len = |x: Item<'_>| x.as_obj().unwrap().str().unwrap().len();
            len(a).cmp(&len(b))
        };
        ListMut::of(&cx, &mut xs)
            .unwrap()
            .sort_by::<CollError>(&mut cx, |_, a, b| Ok(by_len(a, b)))
            .unwrap();
        assert_eq!(shown(&xs), r#"["a", "d", "bb", "cc", "ee"]"#);

        // An order that fails leaves the elements as they were.
        let mut calls = 0;
        let e = ListMut::of(&cx, &mut xs)
            .unwrap()
            .sort_by(&mut cx, |_, a, b| {
                calls += 1;
                if calls == 3 {
                    Err(CollError::Null)
                } else {
                    Ok(by_len(b, a))
                }
            });
        assert_eq!(e, Err(CollError::Null));
        assert_eq!(shown(&xs), r#"["a", "d", "bb", "cc", "ee"]"#);

        // Records have no order.
        let two = [1, 2].map(|n| sample(&mut cx, t.point, n));
        let mut xs = list(&mut cx, t.points, two);
        let e = ListMut::of(&cx, &mut xs)
            .unwrap()
            .sort(&mut cx)
            .unwrap_err();
        assert!(matches!(e, CollError::Compare(_)));
        assert_eq!(e.kind(), FaultKind::Internal);
    });
}

/// Strings by their bytes, whether their first eight tell them apart or not:
/// in place in a list that nobody else holds, and in a copy of any other.
#[test]
fn sort_orders_strings_in_place_or_in_a_copy() {
    with!(|t, region, cx| {
        let texts = [
            "sessions-2",
            "b",
            "",
            "sessions",
            "sessions-10",
            "sessionr",
            "é",
        ];
        let mut xs = strs(&mut cx, t, &texts);
        let before = xs.clone();
        ListMut::of(&cx, &mut xs).unwrap().sort(&mut cx).unwrap();
        let sorted = r#"["", "b", "sessionr", "sessions", "sessions-10", "sessions-2", "é"]"#;
        assert_eq!(shown(&xs), sorted);
        assert!(shown(&before).starts_with(r#"["sessions-2", "b""#));
        check_list(xs.val()).unwrap();

        let at = xs.val().as_ptr();
        let mut var = ListMut::of(&cx, &mut xs).unwrap();
        var.reverse(&mut cx).unwrap();
        var.sort(&mut cx).unwrap();
        assert_eq!(shown(&xs), sorted);
        assert_eq!(xs.val().as_ptr(), at, "in place where nobody else looks");
    });
}

#[test]
fn an_element_is_found_by_the_equality_of_values() {
    with!(|t, region, cx| {
        let xs = list(&mut cx, t.floats, [1.0, -0.0, f64::NAN, 1.0].map(float));
        let at = |v: f64| list_position(xs.val(), Item::Scalar(Scalar::Float(v))).unwrap();
        assert_eq!(at(1.0), Some(0), "the first of equal elements");
        assert_eq!(at(0.0), Some(1));
        assert_eq!(at(-f64::NAN), Some(2));
        assert_eq!(at(2.0), None);

        let xs = list(&mut cx, t.maybe_ints, [int(0), Value::Null]);
        assert!(list_contains(xs.val(), Item::Null).unwrap());
        assert_eq!(
            list_position(xs.val(), Item::Null),
            Ok(Some(1)),
            "not the zero"
        );
        let xs = ints(&mut cx, t, &[]);
        assert!(!list_contains(xs.val(), Item::Scalar(Scalar::Int(0))).unwrap());

        let points: Vec<_> = (0..4).map(|n| sample(&mut cx, t.point, n)).collect();
        let xs = list(&mut cx, t.points, points);
        for n in 0..4 {
            let p = sample(&mut cx, t.point, n);
            assert_eq!(list_position(xs.val(), item(&p)), Ok(Some(n as usize)));
        }
    });
}

/// §7.4(2): a path through elements copies what others hold too, and only
/// that.
#[test]
fn a_path_through_an_element_changes_one_holder() {
    with!(|t, region, cx| {
        let inner = ints(&mut cx, t, &[1, 2]);
        let lists = [inner.clone(), inner.clone()].map(Value::Obj);
        let mut xs = list(&mut cx, t.lists, lists);
        let kept = xs.clone();
        // xs[1][0] = 9
        let mut m = ListMut::of(&cx, &mut xs).unwrap();
        let elem = m.elem_mut(&mut cx, 1).unwrap();
        ListMut::at(&cx, elem)
            .unwrap()
            .set(&mut cx, 0, int(9))
            .unwrap();
        assert_eq!(shown(&xs), "[[1, 2], [9, 2]]");
        assert_eq!(shown(&kept), "[[1, 2], [1, 2]]");
        assert_eq!(shown(&inner), "[1, 2]");
        let allocated = region.stats().allocated;
        let mut m = ListMut::of(&cx, &mut xs).unwrap();
        let elem = m.elem_mut(&mut cx, 1).unwrap();
        ListMut::at(&cx, elem)
            .unwrap()
            .set(&mut cx, 1, int(8))
            .unwrap();
        assert_eq!(region.stats().allocated, allocated, "held once by now");
        assert_eq!(shown(&xs), "[[1, 2], [9, 8]]");
        let mut m = ListMut::of(&cx, &mut xs).unwrap();
        assert_eq!(m.elem_mut(&mut cx, 2).unwrap_err(), index_error(2, 2));

        // A field of a record, through T-RT-02's access.
        let mut b = NewObj::fields(&mut cx, &t.descs[t.holder]).unwrap();
        b.set(0, inner.clone()).unwrap();
        b.set(1, prices(&mut cx, t, &[])).unwrap();
        b.set(2, list(&mut cx, t.maps, [])).unwrap();
        let mut holder = make_unique(&mut cx, b.finish().unwrap()).unwrap();
        let mut access = holder.as_mut();
        let field = access.field_mut(&mut cx, 0).unwrap();
        ListMut::at(&cx, field)
            .unwrap()
            .push(&mut cx, int(3))
            .unwrap();
        let field = holder.val().field(0).unwrap();
        assert_eq!(show(field), "[1, 2, 3]");
        assert_eq!(shown(&inner), "[1, 2]");
    });
}

#[test]
fn a_value_of_another_type_is_refused_and_given_back() {
    with!(|t, region, cx| {
        let mut xs = ints(&mut cx, t, &[1]);
        let wrong = |v: Result<(), CollError>, e| {
            let got = v.unwrap_err();
            assert_eq!(got, CollError::Write(e));
            assert_eq!(got.kind(), FaultKind::Internal);
        };
        let s = str_value(&mut cx, "s");
        let mut m = ListMut::of(&cx, &mut xs).unwrap();
        wrong(m.push(&mut cx, s), WriteError::WrongKind);
        wrong(m.push(&mut cx, Value::Null), WriteError::NotNullable);
        wrong(m.push(&mut cx, Value::Void), WriteError::NoValue);
        wrong(m.insert(&mut cx, 0, float(1.0)), WriteError::WrongKind);
        wrong(
            m.set(&mut cx, 0, Value::Null).map(drop),
            WriteError::NotNullable,
        );
        assert_eq!(shown(&xs), "[1]");

        let mut xs = list(&mut cx, t.lists, []);
        let other = strs(&mut cx, t, &["x"]);
        let good = ints(&mut cx, t, &[1]);
        let mut m = ListMut::of(&cx, &mut xs).unwrap();
        m.push(&mut cx, Value::Obj(good)).unwrap();
        wrong(m.push(&mut cx, Value::Obj(other)), WriteError::WrongType);
        wrong(m.push(&mut cx, int(1)), WriteError::WrongKind);
        assert_eq!(shown(&xs), "[[1]]");

        let word = text(&mut cx, "no list");
        assert!(matches!(list_get(word.val(), 0), Err(CollError::Write(_))));
        let mut held = word.clone();
        assert!(ListMut::of(&cx, &mut held).is_err());
        assert!(list_slice(&mut cx, &word, 0, 0, RangeEnd::Included).is_err());
        assert!(list_with_capacity(&mut cx, &t.descs[t.str_int], 0).is_err());
    });
}

#[test]
fn a_list_past_the_limit_is_refused_before_memory_is_taken() {
    with!(|t, region, cx| {
        let mut xs = ints(&mut cx, t, &[1, 2]);
        let before = region.stats();
        let too_long = |r: Result<(), CollError>| {
            let e = r.unwrap_err();
            assert_eq!(e, CollError::TooLong);
            assert_eq!(e.kind(), FaultKind::Overflow);
        };
        let max = MAX_LEN as usize;
        for ty in [t.ints, t.maybe_ints, t.strs, t.bools] {
            for cap in [max + 1, usize::MAX] {
                too_long(list_with_capacity(&mut cx, &t.descs[ty], cap).map(drop));
            }
        }
        let mut m = ListMut::of(&cx, &mut xs).unwrap();
        for more in [max - 1, max, usize::MAX] {
            too_long(m.reserve(&mut cx, more));
        }
        // A shared one too.
        let kept = xs.clone();
        let mut m = ListMut::of(&cx, &mut xs).unwrap();
        too_long(m.reserve(&mut cx, max));
        assert!(xs.val().ptr_eq(kept.val()));
        assert_eq!(region.stats(), before);
    });
}

#[test]
fn a_table_that_is_not_the_contexts_is_refused() {
    let (t, other) = (types(), new_types());
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let mut their_host = RegionHost::new(&region, &other.descs);
    let mut theirs = their_host.cx();
    let foreign = CollError::Copy(CopyError::ForeignTable);
    let e = list_with_capacity(&mut cx, &other.descs[other.ints], 1).unwrap_err();
    assert_eq!(e, foreign);
    let mut xs = ints(&mut cx, t, &[1, 2]);
    assert_eq!(ListMut::of(&theirs, &mut xs).unwrap_err(), foreign);
    let part = list_slice(&mut theirs, &xs, 0, 0, RangeEnd::Included);
    assert_eq!(part.unwrap_err(), foreign);
    // A handle whose list must move, given another context.
    let kept: Owned<'_> = xs.clone();
    let mut m = ListMut::of(&cx, &mut xs).unwrap();
    assert_eq!(m.push(&mut theirs, int(3)).unwrap_err(), foreign);
    assert_eq!(m.clear(&mut theirs).unwrap_err(), foreign);
    assert!(xs.val().ptr_eq(kept.val()));
    drop((xs, kept));
    assert_eq!(region.stats().live(), 0);
}

/// A null element keeps no trace of what stood in its place: the equality of
/// lists compares their bytes.
#[test]
fn a_null_element_leaves_nothing_behind() {
    with!(|t, region, cx| {
        let mut a = list(&mut cx, t.maybe_ints, [int(7), int(8), int(9)]);
        let mut m = ListMut::of(&cx, &mut a).unwrap();
        m.set(&mut cx, 1, Value::Null).unwrap();
        m.pop(&mut cx).unwrap();
        m.insert(&mut cx, 0, Value::Null).unwrap();
        m.remove_at(&mut cx, 1).unwrap();
        let b = list(&mut cx, t.maybe_ints, [Value::Null, Value::Null]);
        assert!(equal(a.val(), b.val()));
        assert_eq!(hash(a.val()), hash(b.val()));
        check_list(a.val()).unwrap();
    });
}
