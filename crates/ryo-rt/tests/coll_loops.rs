//! Loops (§7.7) and ranges: the items of each sequence, and that nothing
//! done to a variable inside the body changes what the loop goes over.

mod coll_support;

use core::future::{Future, poll_fn};
use core::pin::{Pin, pin};
use core::task::{Context, Poll, Waker};

use coll_support::*;
use ryo_rt::abi::{Item, NativeCx, Owned, Value};
use ryo_rt::cmp;
use ryo_rt::coll::{
    CollError, IntRange, ListIter, ListMut, MapIter, MapMut, RangeEnd, map_empty, range_contains,
};
use ryo_rt::desc::OwnerBodies;
use ryo_rt::layout::{Scalar, Uuid};

const ENDS: [RangeEnd; 2] = [RangeEnd::Included, RangeEnd::Excluded];

#[test]
fn a_range_of_ints_yields_each_once_in_order() {
    let all = |from, to, end| IntRange::new(from, to, end).collect::<Vec<_>>();
    assert_eq!(all(0, 3, RangeEnd::Included), [0, 1, 2, 3]);
    assert_eq!(all(0, 3, RangeEnd::Excluded), [0, 1, 2]);
    assert_eq!(all(-2, 1, RangeEnd::Included), [-2, -1, 0, 1]);
    assert_eq!(all(5, 5, RangeEnd::Included), [5]);
    for (from, to, end) in [
        (5, 5, RangeEnd::Excluded),
        (5, 4, RangeEnd::Included),
        (5, 4, RangeEnd::Excluded),
        (i64::MAX, i64::MIN, RangeEnd::Included),
        (i64::MIN, i64::MIN, RangeEnd::Excluded),
        (i64::MAX, i64::MAX, RangeEnd::Excluded),
    ] {
        let mut r = IntRange::new(from, to, end);
        assert_eq!(
            (r.left(), r.next(), r.next()),
            (0, None, None),
            "{from}{end}{to}"
        );
    }
}

#[test]
fn a_range_ends_at_the_largest_int_without_overflow() {
    let (min, max) = (i64::MIN, i64::MAX);
    let all: Vec<_> = IntRange::new(max - 2, max, RangeEnd::Included).collect();
    assert_eq!(all, [max - 2, max - 1, max]);
    let all: Vec<_> = IntRange::new(max - 2, max, RangeEnd::Excluded).collect();
    assert_eq!(all, [max - 2, max - 1]);
    let mut r = IntRange::new(max, max, RangeEnd::Included);
    assert_eq!((r.next(), r.next(), r.next()), (Some(max), None, None));
    assert_eq!(
        IntRange::new(min, min, RangeEnd::Included).collect::<Vec<_>>(),
        [min]
    );
    assert_eq!(
        IntRange::new(min, min + 1, RangeEnd::Excluded).next(),
        Some(min)
    );
    assert_eq!(IntRange::new(min, max, RangeEnd::Included).left(), 1 << 64);
    assert_eq!(
        IntRange::new(min, max, RangeEnd::Excluded).left(),
        (1 << 64) - 1
    );
}

/// The state of a loop over a range is what is left of it.
#[test]
fn a_range_is_kept_half_way() {
    let mut r = IntRange::new(1, 5, RangeEnd::Included);
    assert_eq!((r.next(), r.next()), (Some(1), Some(2)));
    let mut kept = r.clone();
    assert_eq!(r.by_ref().sum::<i64>(), 12);
    assert_eq!((kept.left(), kept.next()), (3, Some(3)));
}

/// `x in a..b` over every ordered type, against the order of §6.3 between
/// samples of it.
#[test]
fn membership_in_a_range_follows_the_order_of_each_type() {
    let mut b = Build::new();
    let kinds = key_types(&mut b);
    let descs = b.b.build().unwrap();
    let region = ryo_rt::region::Region::new();
    let mut host = ryo_rt::region::RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    for ty in kinds.all.into_iter().step_by(sized(1, 4)) {
        let n = sized(9, 2) as u64;
        let values: Vec<_> = (0..n).map(|i| sample(&mut cx, ty, i * 3)).collect();
        let less = |a: &Value<'_>, b: &Value<'_>| {
            cmp::cmp(&OwnerBodies, item(a), item(b)).unwrap().is_lt()
        };
        for from in &values {
            for to in &values {
                for x in &values {
                    for end in ENDS {
                        let want = !less(x, from)
                            && match end {
                                RangeEnd::Included => !less(to, x),
                                RangeEnd::Excluded => less(x, to),
                            };
                        let got = range_contains(item(from), item(to), end, item(x)).unwrap();
                        assert_eq!(
                            got,
                            want,
                            "{} in {}{end}{}",
                            show_value(x),
                            show_value(from),
                            show_value(to)
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn membership_at_the_edges_of_floats() {
    let f = |v| Item::Scalar(Scalar::Float(v));
    let within = |a, b, end, x| range_contains(f(a), f(b), end, f(x)).unwrap();
    use RangeEnd::{Excluded, Included};
    // Both zeros are one number, and NaN comes after every other.
    assert!(within(0.0, 1.0, Included, -0.0));
    assert!(!within(-1.0, 0.0, Excluded, -0.0));
    assert!(!within(0.0, f64::INFINITY, Included, f64::NAN));
    assert!(within(0.0, f64::NAN, Included, f64::NAN));
    assert!(within(0.0, f64::NAN, Excluded, f64::INFINITY));
    // A `null`, which the checker lets nowhere near, comes before them all.
    let zero = f(0.0);
    let null = |from, to, x| range_contains(from, to, Included, x).unwrap();
    assert!(!null(zero, f(1.0), Item::Null));
    assert!(null(Item::Null, f(1.0), zero) && !null(Item::Null, f(-1.0), zero));
    assert!(!null(zero, Item::Null, zero) && !null(f(-1.0), Item::Null, zero));
    // Two types are the compiler's mistake.
    let id = Item::Scalar(Scalar::Uuid(Uuid(1)));
    let e = range_contains(f(0.0), f(1.0), Included, id).unwrap_err();
    assert!(matches!(e, CollError::Compare(_)));
}

#[test]
fn a_loop_over_a_list_gives_index_and_element() {
    with!(|t, region, cx| {
        let xs = list(&mut cx, t.maybe_ints, [int(5), Value::Null, int(7)]);
        let mut items = ListIter::new(xs.clone()).unwrap();
        assert_eq!(items.len(), 3);
        let mut seen = Vec::new();
        while let (i, Some(v)) = (items.position(), items.next()) {
            seen.push((i, show_value(&v)));
        }
        assert_eq!(
            seen,
            [(0, "5"), (1, "null"), (2, "7")].map(|(i, s)| (i, s.to_owned()))
        );
        assert!(items.next().is_none() && items.next_item().is_none());
        // The borrowed step gives the same.
        let mut items = ListIter::new(xs.clone()).unwrap();
        let mut n = 0;
        while let Some(v) = items.next_item() {
            assert_eq!(show(v), seen[n].1);
            n += 1;
        }
        assert_eq!(n, 3);
        let empty = list(&mut cx, t.ints, []);
        assert!(ListIter::new(empty).unwrap().next().is_none());
        let word = text(&mut cx, "a word");
        assert!(ListIter::new(word).is_err());
    });
}

#[test]
fn a_map_is_looped_over_from_its_least_key_to_its_greatest() {
    with!(|t, region, cx| {
        for n in [0, 1, 5, 34, sized(300, 2) as i64] {
            // A prime above every `n`, so each key comes once.
            let m = squares(&mut cx, t, (0..n).map(|i| i * 1_009 % n));
            let len = n as usize;
            let entries = MapIter::new(m.clone()).unwrap();
            assert_eq!(entries.len(), len);
            let mut before = None;
            let mut steps = 0;
            for (k, v) in entries {
                let (Value::Scalar(Scalar::Int(k)), Value::Scalar(Scalar::Int(v))) = (k, v) else {
                    panic!("two ints")
                };
                assert_eq!(v, k * k);
                assert!(before < Some(k));
                before = Some(k);
                steps += 1;
            }
            assert_eq!(steps, len);
        }
    });
}

/// What a body does to the variable that its loop came from.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Does {
    Push,
    Set,
    RemoveFirst,
    Clear,
    Assign,
}

const DOES: [Does; 5] = [
    Does::Push,
    Does::Set,
    Does::RemoveFirst,
    Does::Clear,
    Does::Assign,
];

#[test]
fn a_list_changed_inside_its_loop_does_not_change_the_loop() {
    with!(|t, region, cx| {
        for does in DOES {
            // The program's `var xs`, and `for x in xs`.
            let mut xs = ints(&mut cx, t, &[1, 2, 3, 4]);
            let mut seen = Vec::new();
            let mut copies = Vec::new();
            for x in ListIter::new(xs.clone()).unwrap() {
                seen.push(show_value(&x));
                let before = region.stats().allocated;
                let mut m = ListMut::of(&cx, &mut xs).unwrap();
                match does {
                    Does::Push => m.push(&mut cx, x).unwrap(),
                    Does::Set => drop(m.set(&mut cx, 3, int(0)).unwrap()),
                    Does::RemoveFirst => drop(m.remove_at(&mut cx, 0).unwrap()),
                    Does::Clear => m.clear(&mut cx).unwrap(),
                    Does::Assign => xs = ints(&mut cx, t, &[9]),
                }
                copies.push(region.stats().allocated - before);
            }
            assert_eq!(seen, ["1", "2", "3", "4"], "{does:?}");
            let want = match does {
                Does::Push => "[1, 2, 3, 4, 1, 2, 3, 4]",
                Does::Set => "[1, 2, 3, 0]",
                Does::RemoveFirst | Does::Clear => "[]",
                Does::Assign => "[9]",
            };
            assert_eq!(shown(&xs), want, "{does:?}");
            // The first change makes the variable's copy, with room to grow;
            // the others find it held once.
            if does != Does::Assign {
                assert_eq!(copies, [1, 0, 0, 0], "{does:?}");
            }
        }
    });
}

#[test]
fn a_map_changed_inside_its_loop_does_not_change_the_loop() {
    with!(|t, region, cx| {
        for n in [sized(4, 2) as i64, sized(200, 34) as i64] {
            for does in DOES {
                if cfg!(miri) && n > 2 && !matches!(does, Does::Push | Does::RemoveFirst) {
                    continue;
                }
                let mut m = squares(&mut cx, t, 0..n);
                let mut keys = Vec::new();
                let mut copies = 0;
                for (k, v) in MapIter::new(m.clone()).unwrap() {
                    let Value::Scalar(Scalar::Int(key)) = k else {
                        panic!("an int")
                    };
                    assert_eq!(show_value(&v), (key * key).to_string());
                    keys.push(key);
                    let before = region.stats().allocated;
                    let mut var = MapMut::of(&cx, &mut m).unwrap();
                    match does {
                        // An entry before the loop's place, and one after.
                        Does::Push => {
                            var.insert(&mut cx, int(-key - 1), int(0)).unwrap();
                            var.insert(&mut cx, int(key + n), int(0)).unwrap();
                        }
                        Does::Set => drop(var.insert(&mut cx, k, int(-1)).unwrap()),
                        // The key that comes next.
                        Does::RemoveFirst => {
                            let next = Item::Scalar(Scalar::Int(key + 1));
                            var.remove(&mut cx, next).unwrap();
                        }
                        Does::Clear => var.clear(&mut cx).unwrap(),
                        Does::Assign => m = map_empty(&mut cx, &t.descs[t.int_int]).unwrap(),
                    }
                    let made = region.stats().allocated - before;
                    if keys.len() == 1 && does != Does::Assign {
                        assert_eq!(made, 1, "{does:?}: the variable's copy");
                    }
                    copies += made;
                }
                assert!(keys.iter().copied().eq(0..n), "{does:?}");
                // A copy, and beside it only blocks of another size.
                match does {
                    Does::Set => assert_eq!(copies, 1),
                    Does::Push | Does::RemoveFirst => assert!(copies < 8, "{copies}"),
                    Does::Clear => assert_eq!(copies, 1, "one empty map"),
                    Does::Assign => {}
                }
            }
        }
    });
}

/// A variable of maps in a loop over a list that it changes through a path.
#[test]
fn a_nested_change_inside_a_loop_stays_out_of_it() {
    with!(|t, region, cx| {
        let maps = [&[("a", 1)][..], &[("a", 2), ("b", 3)]];
        let maps: Vec<_> = maps
            .into_iter()
            .map(|m| Value::Obj(prices(&mut cx, t, m)))
            .collect();
        let mut xs = list(&mut cx, t.maps, maps);
        let mut seen = Vec::new();
        let mut items = ListIter::new(xs.clone()).unwrap();
        while let (i, Some(m)) = (items.position(), items.next()) {
            // xs[i]["a"] = 0, and for the other element too.
            for i in [i as i64, 1 - i as i64] {
                let key = str_value(&mut cx, "a");
                let mut list = ListMut::of(&cx, &mut xs).unwrap();
                let elem = list.elem_mut(&mut cx, i).unwrap();
                let mut map = MapMut::at(&cx, elem).unwrap();
                map.insert(&mut cx, key, int(0)).unwrap();
            }
            seen.push(show_value(&m));
        }
        assert_eq!(seen, [r#"["a": 1]"#, r#"["a": 2, "b": 3]"#]);
        assert_eq!(shown(&xs), r#"[["a": 0], ["a": 0, "b": 3]]"#);
    });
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
    .await;
}

/// The state of a loop is a value that a waiting task keeps: a future holds
/// it across its waits, while the variable changes outside.
#[test]
fn a_suspended_loop_keeps_what_it_goes_over() {
    with!(|t, region, cx| {
        let mut xs = ints(&mut cx, t, &[1, 2, 3]);
        let mut m = squares(&mut cx, t, [3, 1, 2]);
        let numbers = IntRange::new(1, 3, RangeEnd::Included);
        type Task<'r> = Pin<Box<dyn Future<Output = Vec<String>> + 'r>>;
        fn task<'r>(list: Owned<'r>, map: Owned<'r>, numbers: IntRange) -> Task<'r> {
            let mut list = ListIter::new(list).unwrap();
            let mut map = MapIter::new(map).unwrap();
            let mut numbers = numbers;
            Box::pin(async move {
                let mut seen = Vec::new();
                while let (Some(n), Some(x), Some((k, v))) =
                    (numbers.next(), list.next(), map.next())
                {
                    pause().await;
                    let [x, k, v] = [x, k, v].map(|v| show_value(&v));
                    seen.push(format!("{n} {x} {k}:{v}"));
                }
                seen
            })
        }
        let mut running = pin!(task(xs.clone(), m.clone(), numbers));
        let mut waker = Context::from_waker(Waker::noop());
        let mut polls = 0;
        let seen = loop {
            match running.as_mut().poll(&mut waker) {
                Poll::Ready(seen) => break seen,
                Poll::Pending => {
                    polls += 1;
                    change(&mut cx, &mut xs, &mut m, polls);
                }
            }
        };
        assert_eq!(polls, 3);
        assert_eq!(seen, ["1 1 1:1", "2 2 2:4", "3 3 3:9"]);
        assert_eq!(shown(&xs), "[1, 2, 3, 1, 2, 3]");
        assert_eq!(shown(&m), "[1: 0, 2: 0, 3: 0]");
    });
}

fn change<'r>(cx: &mut NativeCx<'_, 'r>, xs: &mut Owned<'r>, m: &mut Owned<'r>, n: i64) {
    ListMut::of(cx, xs).unwrap().push(cx, int(n)).unwrap();
    MapMut::of(cx, m)
        .unwrap()
        .insert(cx, int(n), int(0))
        .unwrap();
}

/// A loop left early (`break`, a fault, a dropped task) gives back what is
/// left.
#[test]
fn a_loop_that_ends_early_gives_back_its_count() {
    with!(|t, region, cx| {
        let xs = strs(&mut cx, t, &["a", "b"]);
        let m = prices(&mut cx, t, &[("a", 1), ("b", 2)]);
        let mut items = ListIter::new(xs.clone()).unwrap();
        let mut entries = MapIter::new(m.clone()).unwrap();
        let (x, (k, _)) = (items.next().unwrap(), entries.next().unwrap());
        assert_eq!((xs.val().count(), m.val().count()), (2, 2));
        assert_eq!((items.len(), entries.len()), (1, 1));
        assert!(items.source().val().ptr_eq(xs.val()));
        assert!(entries.source().val().ptr_eq(m.val()));
        drop((items, entries));
        assert_eq!((xs.val().count(), m.val().count()), (1, 1));
        drop((xs, m));
        // What the steps gave outlives the collections.
        assert_eq!(
            (show_value(&x), show_value(&k)),
            (r#""a""#.into(), r#""a""#.into())
        );
    });
}
