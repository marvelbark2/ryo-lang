//! Value semantics and in-place update (T-RT-02): §6.2, §7.4 and each
//! updating method of Annex B.1 that works on a list, as the runtime
//! provides them to natives. Every update is checked twice over: on a
//! value held once, which changes in place (the note to §6.2: that is not
//! observable), and on a value another holder shares, which must still see
//! the old value (§6.2(1)).
//!
//! The map methods of Annex B.1 (`m.remove`, `m.clear`) and the entry
//! added by `m[k] = v` (§7.4(3)) are T-RT-07's, whose maps these
//! operations do not reach.

#![forbid(unsafe_code)]

mod rt02_support;

use std::cmp::Ordering;
use std::fmt::Debug;

use rt02_support::*;
use ryo_rt::abi::{
    Args, CallArg, Called, Failure, FaultKind, Item, Moved, Native, NativeCx, NativeSig, Param,
    ResultShape, Results, Status, Value, WriteError,
};
use ryo_rt::layout::{COUNT_UNIQUE, Scalar, ScalarKind, Slot};
use ryo_rt::rc::{UniqueMut, UpdateError, copy_out, is_unique, make_unique};
use ryo_rt::region::{Region, RegionHost};

/// The order of two `int` items.
fn ord(a: Item<'_>, b: Item<'_>) -> Ordering {
    match (a, b) {
        (Item::Scalar(Scalar::Int(a)), Item::Scalar(Scalar::Int(b))) => a.cmp(&b),
        other => panic!("not ints: {other:?}"),
    }
}

/// `xs.sort()` of an `[int]`.
fn sort_ints<'r>(cx: &mut NativeCx<'_, 'r>, mut u: UniqueMut<'_, 'r>) -> Result<(), UpdateError> {
    u.sort_by(cx, |_, a, b| Ok::<_, UpdateError>(ord(a, b)))
}

fn int(x: i64) -> Value<'static> {
    Value::Scalar(Scalar::Int(x))
}

/// The plain value of an element an update returned.
fn plain_int(v: Value<'_>) -> Option<i64> {
    match v {
        Value::Scalar(Scalar::Int(x)) => Some(x),
        Value::Null => None,
        other => panic!("not an int?: {other:?}"),
    }
}

/// Runs `op` on `[int]` value `xs` three times: held once (no copy, the
/// same object changes), shared from the start (the receiver is copied
/// first), and shared after the receiver was made unique (a count taken
/// through a lent view, so the operation itself must copy). Each time the
/// receiver must end as `expect` and any other holder still see `xs`.
/// Returns what `op` yielded in the three cases.
fn on_ints<R: PartialEq + Debug>(
    xs: &[i64],
    expect: &[i64],
    op: impl for<'c, 'r, 'a> Fn(&mut NativeCx<'c, 'r>, UniqueMut<'a, 'r>) -> R,
) -> R {
    let (descs, ids) = table();
    let region = Region::new();
    let other_host = RegionHost::new(&region, &descs);
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();

    // Held once.
    let a = ints(&mut cx, ids.ints, xs);
    let p = a.val().as_ptr();
    let mut u = make_unique(&mut cx, a).unwrap();
    assert_eq!(u.val().as_ptr(), p, "a value held once is not copied");
    let r1 = op(&mut cx, u.as_mut());
    assert_eq!(read_ints(u.val()), expect, "held once");
    drop(u);

    // Shared from the start.
    let b = ints(&mut cx, ids.ints, xs);
    let other = b.clone();
    let mut u = make_unique(&mut cx, b).unwrap();
    assert!(!u.val().ptr_eq(other.val()), "a shared value is copied");
    assert_eq!(other.val().count(), COUNT_UNIQUE);
    let r2 = op(&mut cx, u.as_mut());
    assert_eq!(read_ints(u.val()), expect, "shared");
    assert_eq!(read_ints(other.val()), xs, "§6.2(1): the other holder");
    drop((u, other));

    // Shared while held as a `Unique`.
    let c = ints(&mut cx, ids.ints, xs);
    let mut u = make_unique(&mut cx, c).unwrap();
    let other = copy_out(u.val(), &other_host, &[]).unwrap();
    assert!(
        other.val().ptr_eq(u.val()),
        "copy_out keeps what is in its region"
    );
    let r3 = op(&mut cx, u.as_mut());
    assert_eq!(read_ints(u.val()), expect, "shared later");
    assert_eq!(read_ints(other.val()), xs, "§6.2(1): the later holder");
    drop((u, other));

    assert_eq!(r1, r2);
    assert_eq!(r1, r3);
    assert_eq!(region.stats().live(), 0, "every count was given back");
    r1
}

#[test]
fn push_appends_one_element() {
    let r = on_ints(&[1, 2, 3], &[1, 2, 3, 4], |cx, mut u| u.push(cx, int(4)));
    assert_eq!(r, Ok(()));
    on_ints(&[], &[7], |cx, mut u| u.push(cx, int(7))).unwrap();
}

#[test]
fn extend_appends_every_element_of_the_other_list() {
    on_ints(&[1, 2], &[1, 2, 3, 4, 5], |cx, mut u| {
        let ys = ints(cx, u.val().desc().id(), &[3, 4, 5]);
        u.extend(cx, &ys)
    })
    .unwrap();
    on_ints(&[1, 2], &[1, 2], |cx, mut u| {
        let ys = ints(cx, u.val().desc().id(), &[]);
        u.extend(cx, &ys)
    })
    .unwrap();
}

#[test]
fn insert_places_before_element_i_from_0_to_the_length() {
    on_ints(&[1, 2, 3], &[0, 1, 2, 3], |cx, mut u| {
        u.insert(cx, 0, int(0))
    })
    .unwrap();
    on_ints(&[1, 2, 3], &[1, 9, 2, 3], |cx, mut u| {
        u.insert(cx, 1, int(9))
    })
    .unwrap();
    on_ints(&[1, 2, 3], &[1, 2, 3, 4], |cx, mut u| {
        u.insert(cx, 3, int(4))
    })
    .unwrap();
    let e = on_ints(&[1, 2, 3], &[1, 2, 3], |cx, mut u| u.insert(cx, 4, int(4)));
    assert_eq!(e, Err(UpdateError::Index { index: 4, len: 3 }));
    assert_eq!(e.unwrap_err().to_fault().kind, FaultKind::Index);
}

#[test]
fn remove_at_yields_the_element_removed() {
    let r = on_ints(&[1, 2, 3], &[1, 3], |cx, mut u| {
        u.remove_at(cx, 1).map(plain_int)
    });
    assert_eq!(r, Ok(Some(2)));
    let r = on_ints(&[1, 2, 3], &[2, 3], |cx, mut u| {
        u.remove_at(cx, 0).map(plain_int)
    });
    assert_eq!(r, Ok(Some(1)));
    let e = on_ints(&[1, 2, 3], &[1, 2, 3], |cx, mut u| {
        u.remove_at(cx, 3).map(plain_int)
    });
    assert_eq!(e, Err(UpdateError::Index { index: 3, len: 3 }));
    assert_eq!(e.unwrap_err().to_fault().kind, FaultKind::Index);
}

#[test]
fn pop_yields_the_last_element_or_leaves_an_empty_list_unchanged() {
    let r = on_ints(&[1, 2, 3], &[1, 2], |cx, mut u| {
        u.pop(cx).map(|v| v.map(plain_int))
    });
    assert_eq!(r, Ok(Some(Some(3))));
    let r = on_ints(&[], &[], |cx, mut u| u.pop(cx).map(|v| v.map(plain_int)));
    assert_eq!(r, Ok(None));
}

#[test]
fn clear_gives_the_empty_list() {
    on_ints(&[1, 2, 3], &[], |cx, mut u| u.clear(cx)).unwrap();
    on_ints(&[], &[], |cx, mut u| u.clear(cx)).unwrap();
}

#[test]
fn sort_orders_the_elements() {
    on_ints(&[3, 1, 2, 1], &[1, 1, 2, 3], sort_ints).unwrap();
    on_ints(&[1, 2, 3], &[1, 2, 3], sort_ints).unwrap();
    on_ints(&[], &[], sort_ints).unwrap();
}

/// A key function and a direction, as `xs.sort_by(f, dir)` gives them; the
/// sort is stable, so equal keys keep their order.
#[test]
fn sort_by_orders_by_a_key_in_either_direction_and_is_stable() {
    // Key: the value divided by 10. Elements with equal keys keep their order.
    let key = |i: Item<'_>| match i {
        Item::Scalar(Scalar::Int(x)) => x / 10,
        other => panic!("{other:?}"),
    };
    on_ints(&[21, 10, 25, 13, 2], &[2, 10, 13, 21, 25], |cx, mut u| {
        u.sort_by(cx, |_, a, b| Ok::<_, UpdateError>(key(a).cmp(&key(b))))
    })
    .unwrap();
    on_ints(&[21, 10, 25, 13, 2], &[21, 25, 10, 13, 2], |cx, mut u| {
        u.sort_by(cx, |_, a, b| Ok::<_, UpdateError>(key(b).cmp(&key(a))))
    })
    .unwrap();
}

/// A comparison that fails (a function value that throws, for
/// `xs.sort_by(f, dir)`) stops the sort and leaves the list as it was.
#[test]
fn a_failing_comparison_leaves_the_list_unchanged() {
    #[derive(Debug, PartialEq)]
    enum E {
        Thrown,
        Update(UpdateError),
    }
    impl From<UpdateError> for E {
        fn from(e: UpdateError) -> E {
            E::Update(e)
        }
    }
    let r = on_ints(&[3, 1, 2], &[3, 1, 2], |cx, mut u| {
        let mut n = 0;
        u.sort_by(cx, |_, _, _| {
            n += 1;
            if n == 2 {
                Err(E::Thrown)
            } else {
                Ok(Ordering::Less)
            }
        })
    });
    assert_eq!(r, Err(E::Thrown));
}

#[test]
fn reverse_reverses_the_order() {
    on_ints(&[1, 2, 3, 4], &[4, 3, 2, 1], |cx, mut u| u.reverse(cx)).unwrap();
    on_ints(&[1, 2, 3], &[3, 2, 1], |cx, mut u| u.reverse(cx)).unwrap();
    on_ints(&[1], &[1], |cx, mut u| u.reverse(cx)).unwrap();
}

/// §7.4(2): assigning one element gives the list a new value that differs
/// only at that index; §7.4(3): a missing index is the fault `index`.
#[test]
fn assigning_an_element_replaces_it_and_a_missing_one_is_the_index_fault() {
    on_ints(&[1, 2, 3], &[1, 20, 3], |cx, mut u| u.set(cx, 1, int(20))).unwrap();
    let e = on_ints(&[1, 2, 3], &[1, 2, 3], |cx, mut u| u.set(cx, 3, int(4)));
    assert_eq!(e, Err(UpdateError::Index { index: 3, len: 3 }));
    assert_eq!(e.unwrap_err().to_fault().kind, FaultKind::Index);
}

/// §7.4(4): a value of the wrong type for the place is refused and changes
/// nothing.
#[test]
fn a_value_that_does_not_fit_the_place_changes_nothing() {
    let e = on_ints(&[1, 2], &[1, 2], |cx, mut u| u.push(cx, Value::Null));
    assert_eq!(e, Err(UpdateError::Write(WriteError::NotNullable)));
    let e = on_ints(&[1, 2], &[1, 2], |cx, mut u| {
        u.push(cx, Value::Scalar(Scalar::Bool(true)))
    });
    assert_eq!(e, Err(UpdateError::Write(WriteError::WrongKind)));
    let e = on_ints(&[1, 2], &[1, 2], |cx, mut u| {
        let t = s(cx, "three");
        u.set(cx, 0, Value::Obj(t))
    });
    assert_eq!(e, Err(UpdateError::Write(WriteError::WrongKind)));
}

/// Lists of nullable scalars keep a validity bitmap: every method moves
/// each element's presence with it.
#[test]
fn nullable_scalars_keep_their_nulls_through_every_method() {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let xs = nints(&mut cx, ids.nints, &[Some(1), None, Some(3)]);
    let other = xs.clone();
    let mut u = make_unique(&mut cx, xs).unwrap();
    let mut m = u.as_mut();
    m.push(&mut cx, Value::Null).unwrap();
    m.insert(&mut cx, 0, Value::Null).unwrap();
    m.insert(&mut cx, 2, int(5)).unwrap();
    assert_eq!(
        read_nints(m.val()),
        [None, Some(1), Some(5), None, Some(3), None]
    );
    assert_eq!(plain_int(m.remove_at(&mut cx, 3).unwrap()), None);
    assert_eq!(read_nints(m.val()), [None, Some(1), Some(5), Some(3), None]);
    m.reverse(&mut cx).unwrap();
    assert_eq!(read_nints(m.val()), [None, Some(3), Some(5), Some(1), None]);
    // Nulls first, then by value.
    m.sort_by(&mut cx, |_, a, b| {
        Ok::<_, UpdateError>(match (a, b) {
            (Item::Null, Item::Null) => Ordering::Equal,
            (Item::Null, _) => Ordering::Less,
            (_, Item::Null) => Ordering::Greater,
            (a, b) => ord(a, b),
        })
    })
    .unwrap();
    assert_eq!(read_nints(m.val()), [None, None, Some(1), Some(3), Some(5)]);
    m.set(&mut cx, 0, int(0)).unwrap();
    m.set(&mut cx, 4, Value::Null).unwrap();
    assert_eq!(read_nints(m.val()), [Some(0), None, Some(1), Some(3), None]);
    assert_eq!(m.pop(&mut cx).unwrap().map(plain_int), Some(None));
    m.truncate(&mut cx, 1).unwrap();
    assert_eq!(read_nints(m.val()), [Some(0)]);
    m.push(&mut cx, Value::Null).unwrap();
    assert_eq!(
        read_nints(m.val()),
        [Some(0), None],
        "a cleared bit stays clear"
    );
    assert_eq!(read_nints(other.val()), [Some(1), None, Some(3)]);
}

/// Elements stored at their storage width (D-18): a `[bool]` holds one
/// byte per element.
#[test]
fn one_byte_elements_move_as_one_byte() {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let desc = &descs[ids.bools];
    let empty = ryo_rt::abi::NewObj::list(&mut cx, desc, 0)
        .unwrap()
        .finish()
        .unwrap();
    let mut u = make_unique(&mut cx, empty).unwrap();
    let mut m = u.as_mut();
    for b in [true, false, false, true, true] {
        m.push(&mut cx, Value::Scalar(Scalar::Bool(b))).unwrap();
    }
    m.insert(&mut cx, 1, Value::Scalar(Scalar::Bool(false)))
        .unwrap();
    m.reverse(&mut cx).unwrap();
    let got: Vec<bool> = (0..m.val().list_len().unwrap())
        .map(|i| m.val().list_get(i).unwrap().as_scalar() == Some(Scalar::Bool(true)))
        .collect();
    assert_eq!(got, [true, true, false, false, false, true]);
    let ryo_rt::desc::Body::List(l) = desc.body() else {
        panic!("a list")
    };
    assert_eq!(l.elem_size(), 1);
}

/// References in a list carry counts: a removed element comes with its
/// count, a replaced or cleared one gives it back.
#[test]
fn reference_elements_move_with_their_counts() {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let xs = strs(&mut cx, ids.strs, &[Some("a"), Some("b"), Some("c")]);
    let b = xs.own_elem(1).unwrap();
    assert_eq!(b.val().count(), 2);
    let mut u = make_unique(&mut cx, xs).unwrap();
    let mut m = u.as_mut();
    let removed = m.remove_at(&mut cx, 1).unwrap();
    let Value::Obj(removed) = removed else {
        panic!("an object")
    };
    assert!(removed.val().ptr_eq(b.val()));
    assert_eq!(b.val().count(), 2, "the list's count moved to the result");
    drop(removed);
    assert_eq!(b.val().count(), 1);
    let live = region.stats().live();
    let z = s(&mut cx, "z");
    m.set(&mut cx, 0, Value::Obj(z)).unwrap();
    assert_eq!(
        region.stats().live(),
        live,
        "the replaced element was freed"
    );
    assert_eq!(read_strs(m.val()), texts(&["z", "c"]));
    m.clear(&mut cx).unwrap();
    assert_eq!(read_strs(m.val()), texts(&[]));
    assert_eq!(
        region.stats().live(),
        live - 2,
        "cleared elements were freed"
    );
    drop(u);
    assert_eq!(region.stats().live(), 1, "only `b` is left");
    drop(b);
    assert_eq!(region.stats().live(), 0);
}

/// Extending with a list of another descriptor checks each element first.
#[test]
fn extend_checks_every_element_before_it_changes_anything() {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let xs = strs(&mut cx, ids.strs, &[Some("a")]);
    let good = strs(&mut cx, ids.nstrs, &[Some("b"), Some("c")]);
    let bad = strs(&mut cx, ids.nstrs, &[Some("d"), None]);
    let mut u = make_unique(&mut cx, xs).unwrap();
    assert_eq!(
        u.as_mut().extend(&mut cx, &bad),
        Err(UpdateError::Write(WriteError::NotNullable))
    );
    assert_eq!(read_strs(u.val()), texts(&["a"]));
    u.as_mut().extend(&mut cx, &good).unwrap();
    assert_eq!(read_strs(u.val()), texts(&["a", "b", "c"]));
    assert_eq!(
        good.own_elem(0).unwrap().val().count(),
        3,
        "two holders and this one"
    );
}

/// §7.4(2): assigning one field gives the variable a new value that differs
/// from the old one only there; an optional field can be made absent and a
/// nullable one null.
#[test]
fn assigning_fields_replaces_them_in_a_copy_or_in_place() {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let empty = lines(&mut cx, &ids, vec![]);
    let c = cart(&mut cx, &ids, 1, empty);
    let old = c.clone();
    let mut u = make_unique(&mut cx, c).unwrap();
    let mut m = u.as_mut();
    m.set_field(&mut cx, cart::ID, int(2)).unwrap();
    let note = s(&mut cx, "gift");
    m.set_field(&mut cx, cart::NOTE, Value::Obj(note)).unwrap();
    let tag = s(&mut cx, "vip");
    m.set_field(&mut cx, cart::TAG, Value::Obj(tag)).unwrap();
    m.set_field(&mut cx, cart::RATING, Value::Null).unwrap();
    let v = m.val();
    assert_eq!(v.field(cart::ID).unwrap().as_scalar(), Some(Scalar::Int(2)));
    assert_eq!(
        v.field(cart::NOTE).unwrap().as_obj().unwrap().str(),
        Some("gift")
    );
    assert_eq!(
        v.field(cart::TAG).unwrap().as_obj().unwrap().str(),
        Some("vip")
    );
    assert_eq!(
        v.field_present(cart::RATING),
        Some(true),
        "present, and null"
    );
    assert!(v.field(cart::RATING).unwrap().is_null());

    m.set_field(&mut cx, cart::RATING, int(5)).unwrap();
    assert_eq!(
        m.val().field(cart::RATING).unwrap().as_scalar(),
        Some(Scalar::Int(5))
    );
    m.set_field_absent(&mut cx, cart::RATING).unwrap();
    assert_eq!(m.val().field_present(cart::RATING), Some(false));
    m.set_field_absent(&mut cx, cart::NOTE).unwrap();
    assert_eq!(m.val().field_present(cart::NOTE), Some(false));
    m.set_field(&mut cx, cart::TAG, Value::Null).unwrap();
    assert!(m.val().field(cart::TAG).unwrap().is_null());

    assert_eq!(
        m.set_field_absent(&mut cx, cart::ID),
        Err(UpdateError::Write(WriteError::NotOptional))
    );
    assert_eq!(
        m.set_field(&mut cx, cart::LINES, Value::Null),
        Err(UpdateError::Write(WriteError::NotNullable))
    );
    let wrong = strs(&mut cx, ids.strs, &[]);
    assert_eq!(
        m.set_field(&mut cx, cart::LINES, Value::Obj(wrong)),
        Err(UpdateError::Write(WriteError::WrongType)),
        "§7.4(4): a `[str]` is not a `[Line]`"
    );
    assert_eq!(
        m.set_field(&mut cx, 9, int(0)),
        Err(UpdateError::Write(WriteError::NoSuchField))
    );

    // §6.2(1): the cart held before the updates is unchanged.
    let o = old.val();
    assert_eq!(o.field(cart::ID).unwrap().as_scalar(), Some(Scalar::Int(1)));
    assert_eq!(o.field_present(cart::NOTE), Some(false));
    assert!(o.field(cart::TAG).unwrap().is_null());
    assert_eq!(o.field_present(cart::RATING), Some(false));
}

/// Nested paths (§7.4(2), such as `a.b[i].c = e`): every level held once
/// changes in place and every shared level is copied, so no other holder
/// of any level sees the change.
#[test]
fn a_nested_path_copies_exactly_the_shared_levels() {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let l0 = line(&mut cx, &ids, "tea", 1);
    let l1 = line(&mut cx, &ids, "rice", 3);
    let ls = lines(&mut cx, &ids, vec![l0, l1]);
    let c = cart(&mut cx, &ids, 7, ls);

    // Held once at every level: everything changes in place.
    let cart_ptr = c.val().as_ptr();
    let lines_ptr = c
        .val()
        .field(cart::LINES)
        .unwrap()
        .as_obj()
        .unwrap()
        .as_ptr();
    let before = region.stats().allocated;
    let mut u = make_unique(&mut cx, c).unwrap();
    {
        let mut m = u.as_mut();
        let mut ls = m.field_mut(&mut cx, cart::LINES).unwrap();
        let mut l = ls.elem_mut(&mut cx, 0).unwrap();
        l.set_field(&mut cx, line::QTY, int(2)).unwrap();
    }
    assert_eq!(region.stats().allocated, before, "nothing was copied");
    assert_eq!(u.val().as_ptr(), cart_ptr);
    let ls = u.val().field(cart::LINES).unwrap().as_obj().unwrap();
    assert_eq!(ls.as_ptr(), lines_ptr);
    assert_eq!(
        read_lines(ls),
        [("tea".to_string(), 2), ("rice".to_string(), 3)]
    );

    // The lines are shared with another holder: they and the line changed
    // are copied; the cart (held once) and the other line are not.
    let c = u.into_owned();
    let held_lines = c.own_field(cart::LINES).unwrap();
    let rice = held_lines.own_elem(1).unwrap();
    let before = region.stats().allocated;
    let mut u = make_unique(&mut cx, c).unwrap();
    {
        let mut m = u.as_mut();
        let mut ls = m.field_mut(&mut cx, cart::LINES).unwrap();
        let mut l = ls.elem_mut(&mut cx, 0).unwrap();
        l.set_field(&mut cx, line::QTY, int(5)).unwrap();
    }
    assert_eq!(
        region.stats().allocated - before,
        2,
        "the shared list and its shared line"
    );
    assert_eq!(
        u.val().as_ptr(),
        cart_ptr,
        "the cart held once changed in place"
    );
    let ls = u.val().field(cart::LINES).unwrap().as_obj().unwrap();
    assert!(!ls.ptr_eq(held_lines.val()));
    assert_eq!(
        read_lines(ls),
        [("tea".to_string(), 5), ("rice".to_string(), 3)]
    );
    assert_eq!(
        read_lines(held_lines.val()),
        [("tea".to_string(), 2), ("rice".to_string(), 3)]
    );
    assert!(
        ls.list_get(1).unwrap().as_obj().unwrap().ptr_eq(rice.val()),
        "unchanged parts are shared"
    );
    assert_eq!(rice.val().count(), 3, "two lists and `rice`");

    // A missing element or a null field has nothing to change in place.
    let mut m = u.as_mut();
    let mut ls = m.field_mut(&mut cx, cart::LINES).unwrap();
    assert_eq!(
        ls.elem_mut(&mut cx, 2).map(|_| ()),
        Err(UpdateError::Index { index: 2, len: 2 })
    );
    let mut m = u.as_mut();
    assert_eq!(
        m.field_mut(&mut cx, cart::TAG).map(|_| ()),
        Err(UpdateError::Null)
    );
    assert_eq!(
        m.field_mut(&mut cx, cart::ID).map(|_| ()),
        Err(UpdateError::Write(WriteError::WrongKind))
    );
    drop((u, held_lines, rice));
    assert_eq!(region.stats().live(), 0);
}

/// `push(xs: [int], x: int) -> [int]` with a moved receiver, as an updating
/// native of the standard library is written.
struct Push;

impl Native for Push {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[
            Param::moved(Slot::REF),
            Param::new(Slot::scalar(ScalarKind::Int)),
        ],
        ResultShape::Value(Slot::REF),
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let xs = args.take(0).expect("not null");
        let x = args.int(1);
        let mut u = match ryo_rt::rc::make_unique_reserving(cx, xs, 1) {
            Ok(u) => u,
            Err(e) => return cx.fail(Failure::Fault(e.to_fault())),
        };
        if let Err(e) = u.as_mut().push(cx, Value::Scalar(Scalar::Int(x))) {
            return cx.fail(Failure::Fault(e.to_fault()));
        }
        out.put(u.into_owned()).unwrap();
        Status::Done
    }
}

/// `count(xs: [int]) -> int` with a borrowed parameter.
struct Count;

impl Native for Count {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::new(Slot::REF)],
        ResultShape::Value(Slot::scalar(ScalarKind::Int)),
    );

    fn run<'r>(_: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, out: &mut Results<'_, 'r>) -> Status {
        let n = args.val(0).unwrap().list_len().unwrap();
        out.put_int(n as i64).unwrap();
        Status::Done
    }
}

fn done<'r>(c: Result<Called<'r>, WriteError>) -> ryo_rt::abi::Owned<'r> {
    match c {
        Ok(Called::Done(Value::Obj(o))) => o,
        other => panic!("{other:?}"),
    }
}

/// A moved argument (D-21) reaches an updating native with the only count,
/// so the receiver changes in place; a borrowed one is retained for the
/// call, so the native copies and the caller's value is unchanged.
#[test]
fn a_moved_receiver_changes_in_place_and_a_borrowed_one_is_copied() {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let x = |v| CallArg::scalar(Scalar::Int(v));

    // From capacity 1: the push of 2 moves the list to capacity 4, the push
    // of 5 to capacity 8; every other push changes the same object.
    let mut xs = ints(&mut cx, ids.ints, &[1]);
    let before = region.stats().allocated;
    let mut moves = 0;
    for v in 2..=8 {
        let p = xs.val().as_ptr();
        let m = Moved::new(xs);
        xs = done(cx.call_native::<Push>(&[CallArg::moved(&m), x(v)], Some(ids.ints)));
        assert!(m.is_taken());
        assert!(is_unique(&xs));
        if xs.val().as_ptr() != p {
            moves += 1;
        }
    }
    assert_eq!(read_ints(xs.val()), [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(moves, 2);
    assert_eq!(
        region.stats().allocated - before,
        2,
        "only the two moves allocated"
    );

    let ys = ints(&mut cx, ids.ints, &[1, 2]);
    let zs = done(cx.call_native::<Push>(&[CallArg::owned(&ys), x(3)], Some(ids.ints)));
    assert_eq!(read_ints(zs.val()), [1, 2, 3]);
    assert_eq!(read_ints(ys.val()), [1, 2], "§6.2(1): the caller's value");
    assert!(!zs.val().ptr_eq(ys.val()));
    assert_eq!(
        ys.val().count(),
        1,
        "the count retained for the call was given back"
    );
}

#[test]
fn a_moved_count_is_given_once() {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let x = CallArg::scalar(Scalar::Int(0));

    // A cell given to a call is empty: a second call with it is refused.
    let xs = ints(&mut cx, ids.ints, &[1]);
    let m = Moved::new(xs);
    let twice = [CallArg::moved(&m), CallArg::moved(&m)];
    assert!(matches!(
        cx.call_native::<Push>(&[twice[0], x], Some(ids.ints))
            .map(|_| ()),
        Ok(())
    ));
    assert!(m.is_taken());
    assert!(matches!(
        cx.call_native::<Push>(&[twice[1], x], Some(ids.ints)),
        Err(WriteError::AlreadySet)
    ));

    // The same cell twice in one call: refused before anything is taken.
    let ys = ints(&mut cx, ids.ints, &[1]);
    let n = Moved::new(ys);
    let both = [CallArg::moved(&n), CallArg::moved(&n)];
    struct Two;
    impl Native for Two {
        const SIG: NativeSig<'static> = NativeSig::new(
            &[Param::moved(Slot::REF), Param::new(Slot::REF)],
            ResultShape::Void,
        );
        fn run<'r>(_: &mut NativeCx<'_, 'r>, _: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
            Status::Done
        }
    }
    assert!(matches!(
        cx.call_native::<Two>(&both, None),
        Err(WriteError::AlreadySet)
    ));
    assert!(!n.is_taken(), "nothing was taken");

    // Given to a borrowed parameter, the count stays in the cell.
    match cx.call_native::<Count>(&[CallArg::moved(&n)], None) {
        Ok(Called::Done(Value::Scalar(Scalar::Int(1)))) => {}
        other => panic!("{other:?}"),
    }
    let ys = n.into_inner().expect("still held");
    assert_eq!(ys.val().count(), 1);
}

/// Pseudo-random `int`s, the same every run.
fn noise(n: usize, seed: u64, modulo: i64) -> Vec<i64> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % modulo as u64) as i64
        })
        .collect()
}

/// The list lengths the sort tests sweep: every length up to 64, then a
/// spread up to 1,000 (fewer under Miri).
fn sort_lengths() -> Vec<usize> {
    if cfg!(miri) {
        return (2..=24).chain([40, 70]).collect();
    }
    (2..=64)
        .chain((65..1000).step_by(37))
        .chain([1000])
        .collect()
}

/// A comparison that fails partway (a key function that throws) stops the
/// sort with that error at whatever point it fails, on lists long enough
/// for every phase of the sort, and the list is left unchanged; it never
/// panics.
#[test]
fn a_comparison_failing_at_any_point_returns_its_error_and_changes_nothing() {
    #[derive(Debug, PartialEq)]
    enum E {
        Thrown(usize),
        Update(UpdateError),
    }
    impl From<UpdateError> for E {
        fn from(e: UpdateError) -> E {
            E::Update(e)
        }
    }
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    for n in sort_lengths() {
        let xs = noise(n, n as u64, 1000);
        // The comparisons an undisturbed sort makes.
        let mut total = 0;
        let l = ints(&mut cx, ids.ints, &xs);
        let mut u = make_unique(&mut cx, l).unwrap();
        u.as_mut()
            .sort_by(&mut cx, |_, a, b| {
                total += 1;
                Ok::<_, E>(ord(a, b))
            })
            .unwrap();
        let mut sorted = xs.clone();
        sorted.sort();
        assert_eq!(read_ints(u.val()), sorted);
        drop(u);
        for fail_at in [1, 2, 3, total / 3, total / 2, 2 * total / 3, total] {
            if fail_at == 0 || fail_at > total {
                continue;
            }
            let l = ints(&mut cx, ids.ints, &xs);
            let mut u = make_unique(&mut cx, l).unwrap();
            let mut made = 0;
            let r = u.as_mut().sort_by(&mut cx, |_, a, b| {
                made += 1;
                if made == fail_at {
                    Err(E::Thrown(made))
                } else {
                    Ok(ord(a, b))
                }
            });
            assert_eq!(r, Err(E::Thrown(fail_at)), "n = {n}, failing at {fail_at}");
            assert_eq!(made, fail_at, "no comparison after the error");
            assert_eq!(read_ints(u.val()), xs, "n = {n}: the list is unchanged");
        }
    }
    assert_eq!(region.stats().live(), 0);
}

/// A comparison that contradicts itself (not a total order) gives some
/// order of the same elements, never a panic.
#[test]
fn a_comparison_that_is_not_a_total_order_gives_a_permutation() {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    for n in sort_lengths() {
        let xs = noise(n, 7 + n as u64, 50);
        let answers = noise(n * 64, 11 + n as u64, 3);
        let mut k = 0;
        let l = ints(&mut cx, ids.ints, &xs);
        let mut u = make_unique(&mut cx, l).unwrap();
        u.as_mut()
            .sort_by(&mut cx, |_, _, _| {
                k += 1;
                Ok::<_, UpdateError>(match answers[k % answers.len()] {
                    0 => Ordering::Less,
                    1 => Ordering::Equal,
                    _ => Ordering::Greater,
                })
            })
            .unwrap();
        let mut got = read_ints(u.val());
        let mut want = xs.clone();
        got.sort();
        want.sort();
        assert_eq!(got, want, "n = {n}: the same elements");
    }
}

/// The sort is stable on long lists too: by a key with many ties, in both
/// directions, it gives what a stable sort of the same elements gives.
#[test]
fn sort_by_is_stable_on_long_lists() {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let key = |i: Item<'_>| match i {
        Item::Scalar(Scalar::Int(x)) => x / 100,
        other => panic!("{other:?}"),
    };
    for n in sort_lengths() {
        let xs = noise(n, 3 + n as u64, 1000);
        for descending in [false, true] {
            let l = ints(&mut cx, ids.ints, &xs);
            let mut u = make_unique(&mut cx, l).unwrap();
            u.as_mut()
                .sort_by(&mut cx, |_, a, b| {
                    let o = key(a).cmp(&key(b));
                    Ok::<_, UpdateError>(if descending { o.reverse() } else { o })
                })
                .unwrap();
            let mut want = xs.clone();
            if descending {
                want.sort_by_key(|x| std::cmp::Reverse(x / 100));
            } else {
                want.sort_by_key(|x| x / 100);
            }
            assert_eq!(
                read_ints(u.val()),
                want,
                "n = {n}, descending: {descending}"
            );
        }
    }
}

/// `xs.extend(xs)` where the argument is the receiver's own object, counted
/// again while the receiver is held as a `Unique` (here by `copy_out`
/// keeping it in its own region): the receiver is copied first, so it ends
/// as `xs ++ xs` and the other holder still sees `xs`.
#[test]
fn extend_with_the_receivers_own_object_counted_again() {
    let (descs, ids) = table();
    let region = Region::new();
    let same_host = RegionHost::new(&region, &descs);
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let l = ints(&mut cx, ids.ints, &[1, 2]);
    let mut u = make_unique(&mut cx, l).unwrap();
    let same = copy_out(u.val(), &same_host, &[]).unwrap();
    assert!(same.val().ptr_eq(u.val()) && same.val().count() == 2);
    u.as_mut().extend(&mut cx, &same).unwrap();
    assert_eq!(read_ints(u.val()), [1, 2, 1, 2]);
    assert_eq!(read_ints(same.val()), [1, 2], "§6.2(1): the other holder");
    assert!(!same.val().ptr_eq(u.val()));
    assert_eq!(same.val().count(), 1);
    drop((u, same));

    // The same for a list of references, whose counts the copy takes.
    let strs_ = strs(&mut cx, ids.strs, &[Some("a"), Some("b")]);
    let mut u = make_unique(&mut cx, strs_).unwrap();
    let same = copy_out(u.val(), &same_host, &[]).unwrap();
    u.as_mut().extend(&mut cx, &same).unwrap();
    assert_eq!(read_strs(u.val()), texts(&["a", "b", "a", "b"]));
    assert_eq!(read_strs(same.val()), texts(&["a", "b"]));
    drop((u, same));
    assert_eq!(region.stats().live(), 0);
}
