//! Changing what a register holds, at the end of a path: `store`,
//! `set_absent`, `exchange` and `list_append`.
//!
//! An update that fails leaves the very object in the register, unchanged
//! (the notes of [`ryo_ir::lir::inst`]). So each goes through the path twice.
//! [`check`] walks it to the end, only reading, and finds every fault that
//! the update can have. Then the change is made, level by level from the
//! outside: a level whose count is the only one is changed in place, and one
//! that others hold is replaced by a copy.
//!
//! ## Alternatives rejected
//!
//! - **One walk that copies as it goes**: a method of [`ryo_rt::rc`] or
//!   [`ryo_rt::coll`] checks no more than the level that it changes. If a step
//!   further in then finds no place, the levels outside it have been replaced
//!   by copies already, and what was borrowed from the old ones may be gone.
//! - **To remember what the first walk found** (the addresses of the levels)
//!   for the second: a level that is copied has another address, and so has
//!   everything the second walk goes to from there.

use ryo_rt::abi::{Fault, FaultKind, Item, NativeCx, Owned, Val, Value};
use ryo_rt::coll::{CollError, ListMut, MapMut, MapRef};
use ryo_rt::desc::{DescId, DescTable};
use ryo_rt::rc::{Unique, UniqueMut, UpdateError, make_unique};

use super::regs;

/// A step of a path whose registers have been read.
#[derive(Clone, Copy, Debug)]
pub(super) enum At<'a> {
    /// To a field: its number in the type that the code states.
    Field {
        ty: DescId,
        field: u32,
    },
    Index {
        at: i64,
        proved: bool,
    },
    Key(Item<'a>),
    /// To the same object, which is of this case.
    Case(DescId),
}

/// What is done at the end of the path.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Change {
    /// Something is put there.
    Put,
    /// The field is made absent.
    Remove,
}

fn internal(message: &'static str) -> Fault {
    Fault::new(FaultKind::Internal, message)
}

/// The number that a field of the type `ty` has in the descriptor of `v`,
/// which may be another entry of the same type and list its fields in
/// another order.
#[inline]
pub(super) fn field_of(
    descs: &DescTable,
    v: Val<'_>,
    ty: DescId,
    field: u32,
) -> Result<usize, Fault> {
    if v.desc().id() == ty {
        return Ok(field as usize);
    }
    descs[ty]
        .field_decls()
        .get(field as usize)
        .and_then(|f| v.desc().field_index(&f.name))
        .ok_or_else(|| internal("a field is not one of the object's type"))
}

/// The element of `list` that an instruction names, or the fault of a place
/// outside: `internal` if a pass has said that it is proved.
#[inline]
pub(super) fn element<'v>(list: Val<'v>, at: i64, proved: bool) -> Result<Item<'v>, Fault> {
    ryo_rt::coll::list_get(list, at).map_err(|e| match proved {
        true => internal("a place that was proved to be in the list is outside"),
        false => e.fault(),
    })
}

/// Walks `path` from `root`, only reading, and finds every fault that a
/// change at its end can have. A map with `limit` entries takes no new one:
/// [`ryo_rt::layout::MAX_LEN`], but in a test.
pub(super) fn check(
    descs: &DescTable,
    root: Val<'_>,
    path: &[At<'_>],
    change: Change,
    limit: usize,
) -> Result<(), Fault> {
    let mut v = root;
    let (last, before) = path.split_last().ok_or_else(|| internal("an empty path"))?;
    for step in before {
        let next = match *step {
            At::Case(ty) => {
                is_case(v, ty)?;
                continue;
            }
            At::Field { ty, field } => v
                .field(field_of(descs, v, ty, field)?)
                .ok_or_else(|| internal("a path goes through a field of another type"))?,
            At::Index { at, proved } => element(v, at, proved)?,
            At::Key(_) => return Err(internal("a path goes through an entry of a map")),
        };
        v = next
            .as_obj()
            .ok_or_else(|| internal("a path goes through a null"))?;
    }
    match *last {
        At::Case(_) => Err(internal("a path ends at no place")),
        At::Field { ty, field } => field_of(descs, v, ty, field).map(|_| ()),
        At::Index { at, proved } => element(v, at, proved).map(|_| ()),
        At::Key(_) if change == Change::Remove => Err(internal("an entry of a map is no field")),
        At::Key(k) => {
            let map = MapRef::of(v).map_err(|e| e.fault())?;
            if map.len() >= limit && !map.has(k).map_err(|e| e.fault())? {
                return Err(CollError::TooLong.fault());
            }
            Ok(())
        }
    }
}

fn is_case(v: Val<'_>, ty: DescId) -> Result<(), Fault> {
    if v.desc().id() == ty {
        Ok(())
    } else {
        Err(internal("a value is of another case than the code says"))
    }
}

/// What [`apply`] does at the end of its path.
#[derive(Debug)]
pub(super) enum Put<'r> {
    /// Puts this value there. The key is that of the last step, if that is
    /// one.
    Value {
        key: Option<Value<'r>>,
        value: Value<'r>,
        /// Whether what was there is wanted.
        take_old: bool,
    },
    /// Makes the field absent.
    Absent,
}

/// Changes what is at the end of `path` in `root`, and gives what `root` is
/// then, and what was at the place if that is wanted.
///
/// [`check`] has found that it can be done, so an error here is a refusal of
/// a type, which no accepted code causes. What `root` is then can still be
/// used, and has the value it had.
pub(super) fn apply<'r>(
    cx: &mut NativeCx<'_, 'r>,
    root: Owned<'r>,
    path: &[At<'_>],
    put: Put<'r>,
) -> (Owned<'r>, Result<Value<'r>, Fault>) {
    let mut unique = match Unique::try_from_owned(root) {
        Ok(unique) => unique,
        Err(shared) => {
            // `make_unique` uses up what it is given also if it fails.
            return match make_unique(cx, shared.clone()) {
                Err(e) => (shared, Err(UpdateError::from(e).to_fault())),
                Ok(mut copy) => match descend(cx, copy.as_mut(), path, put) {
                    Ok(old) => (copy.into_owned(), Ok(old)),
                    Err(fault) => (shared, Err(fault)),
                },
            };
        }
    };
    let done = descend(cx, unique.as_mut(), path, put);
    (unique.into_owned(), done)
}

/// One step from `at` to a level below it, which it is used for from then on.
fn step<'a, 'r>(
    mut at: UniqueMut<'a, 'r>,
    below: impl for<'x> FnOnce(&'x mut UniqueMut<'a, 'r>) -> Result<UniqueMut<'x, 'r>, UpdateError>,
) -> Result<UniqueMut<'a, 'r>, Fault> {
    let level = below(&mut at).map_err(|e| e.to_fault())?;
    // SAFETY: only the first lifetime changes, from that of the borrow of
    // `at`, a local variable, to that of `at` itself. A `UniqueMut` refers to
    // the place that holds the address of its object, and for a level below
    // that place is in the object above it (its documentation), not in the
    // variable. `at` has that object alone for all of `'a`, and nothing uses
    // `at` after this line: it is dropped here, and it has no `Drop`.
    Ok(unsafe { core::mem::transmute::<UniqueMut<'_, 'r>, UniqueMut<'a, 'r>>(level) })
}

/// Goes down `path` and changes what is at its end. It is a loop and not a
/// recursion, since a path is as long as the program writes it.
fn descend<'r>(
    cx: &mut NativeCx<'_, 'r>,
    mut at: UniqueMut<'_, 'r>,
    path: &[At<'_>],
    put: Put<'r>,
) -> Result<Value<'r>, Fault> {
    let descs = cx.descs();
    let (last, before) = path.split_last().ok_or_else(|| internal("an empty path"))?;
    for s in before {
        at = match *s {
            At::Case(_) => at,
            At::Field { ty, field } => {
                let i = field_of(descs, at.val(), ty, field)?;
                step(at, |at| at.field_mut(cx, i))?
            }
            At::Index { at: i, .. } => step(at, |at| at.elem_mut(cx, i as usize))?,
            At::Key(_) => return Err(internal("a path goes through an entry of a map")),
        };
    }
    match (*last, put) {
        (At::Field { ty, field }, put) => {
            let i = field_of(descs, at.val(), ty, field)?;
            let (value, take_old) = match put {
                Put::Absent => {
                    at.set_field_absent(cx, i).map_err(|e| e.to_fault())?;
                    return Ok(Value::Null);
                }
                Put::Value {
                    value, take_old, ..
                } => (value, take_old),
            };
            let old = match at.val().field(i) {
                // SAFETY: the object is of the region `'r`, since `at` has it
                // as one, and so is what its fields hold.
                Some(item) if take_old => unsafe { regs::value_from(item) },
                _ => Value::Null,
            };
            // The field gives its own count back, so what is taken out has as
            // many as before.
            at.set_field(cx, i, value).map_err(|e| e.to_fault())?;
            Ok(old)
        }
        (At::Index { at: i, .. }, Put::Value { value, .. }) => ListMut::at(cx, at)
            .and_then(|mut list| list.set(cx, i, value))
            .map_err(|e| e.fault()),
        (
            At::Key(_),
            Put::Value {
                key: Some(key),
                value,
                ..
            },
        ) => MapMut::at(cx, at)
            .and_then(|mut map| map.insert(cx, key, value))
            .map(|old| old.unwrap_or(Value::Null))
            .map_err(|e| e.fault()),
        _ => Err(internal("a path ends at no place")),
    }
}

#[cfg(test)]
mod tests {
    use ryo_rt::abi::testing::TestHost;
    use ryo_rt::coll::{MAP_HOOKS, MapBuilder};
    use ryo_rt::desc::{DescBuilder, Kind, TyRef};
    use ryo_rt::layout::{MAX_LEN, Scalar};
    use ryo_rt::region::Region;
    use ryo_rt::text::value::new_str;

    use super::*;

    /// A map that has as many entries as there may be takes a new value for a
    /// key that it has, and no new key. A real one does not fit in memory, so
    /// the limit is that of the test.
    #[test]
    fn a_full_map_takes_no_new_entry() {
        let mut b = DescBuilder::new();
        let (key, value) = (TyRef::of(DescId::STR), TyRef::of(DescId::INT));
        let counts = b.add("map<str, int>", Kind::Map { key, value });
        b.set_hooks(counts, &MAP_HOOKS).expect("a map");
        let descs = b.build().expect("a table");
        let region = Region::new();
        let mut host = TestHost::over(&region, &descs);
        let cx = &mut NativeCx::new(&mut host);

        let mut new = MapBuilder::new(cx, &descs[counts]).expect("a map");
        for (n, name) in ["a", "b"].into_iter().enumerate() {
            let key = Value::Obj(new_str(cx, name).expect("a text"));
            let n = Value::Scalar(Scalar::Int(n as i64));
            new.push(cx, key, n).expect("an entry");
        }
        let map = new.finish();
        for (name, limit, fits) in [
            ("a", 2, true),
            ("c", 2, false),
            ("a", 1, true),
            ("c", 3, true),
            ("c", MAX_LEN as usize, true),
        ] {
            let key = new_str(cx, name).expect("a text");
            let path = [At::Key(Item::Obj(key.val()))];
            let found = check(&descs, map.val(), &path, Change::Put, limit);
            let fault = found.err().map(|f| f.kind);
            let expected = (!fits).then_some(FaultKind::Overflow);
            assert_eq!(fault, expected, "`{name}` with a limit of {limit}");
        }
    }

    /// What no accepted code does is a fault, and never more than that.
    #[test]
    fn wrong_paths_are_internal() {
        let descs = DescBuilder::new().build().expect("a table");
        let region = Region::new();
        let mut host = TestHost::over(&region, &descs);
        let cx = &mut NativeCx::new(&mut host);
        let text = new_str(cx, "a").expect("a text");
        let field = At::Field {
            ty: DescId::INT,
            field: 3,
        };
        let key = At::Key(Item::Null);
        let paths: [&[At<'_>]; 6] = [
            &[],
            &[At::Case(DescId::STR)],
            &[key, field],
            &[field],
            &[At::Index {
                at: 0,
                proved: true,
            }],
            &[At::Case(DescId::INT), field],
        ];
        for path in paths {
            let found = check(&descs, text.val(), path, Change::Put, 1);
            let kind = found.expect_err("a fault").kind;
            assert_eq!(kind, FaultKind::Internal, "{path:?}");
        }
        let found = check(&descs, text.val(), &[key], Change::Remove, 1);
        assert_eq!(found.expect_err("a fault").kind, FaultKind::Internal);
    }
}
