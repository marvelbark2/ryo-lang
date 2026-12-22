//! The walks behind [`super::eq`], [`super::cmp`] and [`super::hash`]: an
//! explicit stack of frames over the composite parts of one value (hash)
//! or of two values side by side (equality and order).
//!
//! A pair of composite values pushes one frame, which yields the pairs of
//! parts that still need reading: reference elements of two lists,
//! reference fields of two records, entries of two maps. Scalar parts are
//! compared on the spot, without a frame, and two records of scalars that
//! are the whole comparison without a walk ([`flat_eq`]). The first pair
//! that is not equal decides the whole comparison: for equality any
//! difference does, and for order the only composites are lists (and `T?`),
//! where the first unequal element decides at every level.

use core::cmp::Ordering;
use core::hash::Hasher;
use core::ptr;

use smallvec::SmallVec;
use subtle::ConstantTimeEq;

use super::{Bodies, CmpError, EqStep, MapCursor, hash_scalar, mem, scalar_cmp};
use crate::abi::{Item, Val};
use crate::desc::{Body, Compare, Kind, TypeDesc};
use crate::layout::{ListLayout, Repr, Storage};

/// Frames kept inline before the stack moves to the heap.
const INLINE_FRAMES: usize = 8;

// The bytes per frame that the module's "Cost" section states.
const _: () = assert!(size_of::<Frame<'_>>() <= 64 && size_of::<HashFrame<'_>>() <= 48);

/// The constant every `secret` hashes as: its text leaves no trace in a
/// hash, at the price that values which differ only in secrets collide
/// (see the module's "Hashing" for what that costs, and where).
const SECRET_HASH: u64 = 0x5ec2_e75e_c2e7_5ec2;

/// Equality or order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Mode {
    /// Equality: a result other than `Equal` means "not equal", whichever
    /// it is.
    Eq,
    /// The order of §6.3, which only ordered types have.
    Ord,
}

/// What is left to compare of two composite values.
enum Frame<'v> {
    /// Reference elements `i..n` of two lists of layout `layout`; then
    /// `tail`, the order of their lengths (always `Equal` for equality,
    /// which compares lengths first).
    Elems {
        a: Val<'v>,
        b: Val<'v>,
        layout: ListLayout,
        i: usize,
        n: usize,
        tail: Ordering,
    },
    /// Reference fields of two objects of one body, at `refs[k..]`.
    Refs {
        a: Val<'v>,
        b: Val<'v>,
        refs: &'v [u32],
        k: usize,
    },
    /// The last `left` entries of two maps of one length, from the cursors
    /// `at_a` and `at_b` on.
    Entries {
        a: Val<'v>,
        b: Val<'v>,
        at_a: MapCursor,
        at_b: MapCursor,
        left: usize,
    },
    /// Two bodies that their owner compares, from the cursor `at` on.
    Owned {
        a: Val<'v>,
        b: Val<'v>,
        at: MapCursor,
    },
}

/// The key and the value of one entry of a map.
type Entry<'v> = (Item<'v>, Item<'v>);

/// The next thing a frame asks for.
enum Step<'v> {
    /// Compare these two parts.
    Pair(Item<'v>, Item<'v>),
    /// Compare these two entries.
    Entries(Entry<'v>, Entry<'v>),
    /// The frame is done; this is its result.
    Done(Ordering),
}

impl<'v> Frame<'v> {
    fn next<B: Bodies + ?Sized>(&mut self, bodies: &'v B) -> Result<Step<'v>, CmpError> {
        match self {
            Frame::Elems {
                a,
                b,
                layout,
                i,
                n,
                tail,
            } => {
                while *i < *n {
                    let offset = layout.elem_offset(*i);
                    *i += 1;
                    // SAFETY: element `i` is below both lists' lengths, and
                    // both have this layout of reference elements.
                    let (x, y) = unsafe { (mem::ref_at(*a, offset), mem::ref_at(*b, offset)) };
                    if !mem::same(x, y) {
                        return Ok(Step::Pair(mem::item(x), mem::item(y)));
                    }
                }
                Ok(Step::Done(*tail))
            }
            Frame::Refs { a, b, refs, k } => {
                while let Some(&offset) = refs.get(*k) {
                    *k += 1;
                    // SAFETY: `offset` is a reference field of the body both
                    // objects have.
                    let (x, y) = unsafe {
                        (
                            mem::ref_at(*a, offset as usize),
                            mem::ref_at(*b, offset as usize),
                        )
                    };
                    if !mem::same(x, y) {
                        return Ok(Step::Pair(mem::item(x), mem::item(y)));
                    }
                }
                Ok(Step::Done(Ordering::Equal))
            }
            Frame::Entries {
                a,
                b,
                at_a,
                at_b,
                left,
            } => {
                if *left == 0 {
                    return Ok(Step::Done(Ordering::Equal));
                }
                *left -= 1;
                Ok(Step::Entries(
                    next_entry(bodies, *a, at_a)?,
                    next_entry(bodies, *b, at_b)?,
                ))
            }
            Frame::Owned { a, b, at } => match bodies.eq_step(*a, *b, at)? {
                EqStep::Equal => Ok(Step::Done(Ordering::Equal)),
                EqStep::Differ => Ok(Step::Done(verdict(false))),
                // Where the walk would stop tells where the contents differ.
                EqStep::Nested(..) if a.desc().compare() == Compare::ConstantTime => {
                    Err(CmpError::Malformed {
                        desc: a.desc().id(),
                    })
                }
                EqStep::Nested(x, y) => Ok(Step::Pair(x, y)),
            },
        }
    }
}

/// The entry of `map` at `at`, one of the number its header gives.
fn next_entry<'v, B: Bodies + ?Sized>(
    bodies: &'v B,
    map: Val<'v>,
    at: &mut MapCursor,
) -> Result<Entry<'v>, CmpError> {
    bodies.next_entry(map, at).ok_or(CmpError::NoBody {
        desc: map.desc().id(),
    })
}

/// The result of equality for "equal" and "not equal".
#[inline(always)]
fn verdict(equal: bool) -> Ordering {
    if equal {
        Ordering::Equal
    } else {
        Ordering::Less
    }
}

struct Walk<'v, B: ?Sized> {
    bodies: &'v B,
    mode: Mode,
    stack: SmallVec<[Frame<'v>; INLINE_FRAMES]>,
}

/// Compares `a` and `b` in `mode`.
#[inline]
pub(super) fn compare<'v, B: Bodies + ?Sized>(
    bodies: &'v B,
    mode: Mode,
    a: Item<'v>,
    b: Item<'v>,
) -> Result<Ordering, CmpError> {
    if mode == Mode::Eq
        && let (Item::Obj(x), Item::Obj(y)) = (a, b)
        && let Some(equal) = flat_eq(x, y)
    {
        return Ok(verdict(equal));
    }
    walk(bodies, mode, a, b)
}

/// Equality of two objects of one descriptor whose fields are all scalars
/// (a record, row, error or case), answered before a [`Walk`] and its
/// inline stack are made. `None` for any other pair, which [`walk`]
/// compares; where such objects are parts of a larger value, or name two
/// descriptors, [`Walk::fields`] answers by the same function.
#[inline(always)]
fn flat_eq(x: Val<'_>, y: Val<'_>) -> Option<bool> {
    let d = x.desc();
    // `Compare::Fields` also says that the objects are data (§6.1): the
    // descriptor of a closure, which has fields too, says `Compare::None`.
    if !ptr::eq(d, y.desc()) || d.compare() != Compare::Fields {
        return None;
    }
    let layout = d.fields_layout()?;
    if !layout.refs().is_empty() {
        return None;
    }
    // SAFETY: both objects name `d`, so both have its body, which has no
    // references.
    Some(unsafe { mem::flat_body_eq(x, y, layout) })
}

/// The general comparison: every pair [`flat_eq`] does not answer. Kept out
/// of line, so that a comparison answered without it does not set up its
/// stack.
#[inline(never)]
fn walk<'v, B: Bodies + ?Sized>(
    bodies: &'v B,
    mode: Mode,
    a: Item<'v>,
    b: Item<'v>,
) -> Result<Ordering, CmpError> {
    let mut w = Walk {
        bodies,
        mode,
        stack: SmallVec::new(),
    };
    let first = w.pair(a, b)?;
    if first != Ordering::Equal {
        return Ok(first);
    }
    while let Some(top) = w.stack.last_mut() {
        match top.next(w.bodies)? {
            Step::Pair(x, y) => {
                let o = w.pair(x, y)?;
                if o != Ordering::Equal {
                    return Ok(o);
                }
            }
            // Maps have equality only, for which the parts may be compared
            // in any order: what the keys leave to compare waits beneath
            // what the values do.
            Step::Entries((ka, va), (kb, vb)) => {
                for (x, y) in [(ka, kb), (va, vb)] {
                    let o = w.pair(x, y)?;
                    if o != Ordering::Equal {
                        return Ok(o);
                    }
                }
            }
            Step::Done(o) => {
                w.stack.pop();
                if o != Ordering::Equal {
                    return Ok(o);
                }
            }
        }
    }
    Ok(Ordering::Equal)
}

impl<'v, B: Bodies + ?Sized> Walk<'v, B> {
    /// Checks that values of `d` have the rule the mode needs.
    #[inline(always)]
    fn check(&self, d: &TypeDesc) -> Result<(), CmpError> {
        if d.compare() == Compare::None {
            return Err(CmpError::NotData { desc: d.id() });
        }
        if self.mode == Mode::Ord && !d.ordered() {
            return Err(CmpError::NotOrdered { desc: d.id() });
        }
        Ok(())
    }

    /// Compares one pair of parts, deciding it or pushing a frame for what
    /// is left (and answering `Equal` for now).
    #[inline]
    fn pair(&mut self, a: Item<'v>, b: Item<'v>) -> Result<Ordering, CmpError> {
        match (a, b) {
            (Item::Null, Item::Null) => Ok(Ordering::Equal),
            // `null` first (§6.3, row `T?`), after checking that the other
            // side may be compared at all.
            (Item::Null, Item::Obj(v)) => self.check(v.desc()).map(|()| Ordering::Less),
            (Item::Obj(v), Item::Null) => self.check(v.desc()).map(|()| Ordering::Greater),
            (Item::Null, Item::Scalar(_)) => Ok(Ordering::Less),
            (Item::Scalar(_), Item::Null) => Ok(Ordering::Greater),
            (Item::Scalar(x), Item::Scalar(y)) => scalar_cmp(x, y),
            (Item::Obj(x), Item::Obj(y)) => self.objects(x, y),
            (Item::Scalar(_), Item::Obj(_)) | (Item::Obj(_), Item::Scalar(_)) => {
                Err(CmpError::Mismatch)
            }
        }
    }

    fn objects(&mut self, x: Val<'v>, y: Val<'v>) -> Result<Ordering, CmpError> {
        let (da, db) = (x.desc(), y.desc());
        self.check(da)?;
        if !ptr::eq(da, db) {
            self.check(db)?;
            if da.class != db.class {
                // Only equality reaches here: neither errors nor cases are
                // ordered. Another declared error type (SFI-16's interim
                // reading) or another case of one enum is a value that is
                // not equal; anything else is another type.
                return match (da.kind(), db.kind()) {
                    (Kind::Error { .. }, Kind::Error { .. }) => Ok(verdict(false)),
                    (Kind::Case { parent: pa, .. }, Kind::Case { parent: pb, .. }) if pa == pb => {
                        Ok(verdict(false))
                    }
                    _ => Err(CmpError::Mismatch),
                };
            }
        }
        if x.ptr_eq(y) {
            return Ok(Ordering::Equal);
        }
        let malformed = CmpError::Malformed { desc: da.id() };
        match da.compare() {
            Compare::Bytes => {
                let (Some(p), Some(q)) = (x.bytes(), y.bytes()) else {
                    return Err(malformed);
                };
                Ok(match self.mode {
                    Mode::Eq => verdict(p == q),
                    Mode::Ord => p.cmp(q),
                })
            }
            Compare::ConstantTime => match da.body() {
                Body::Bytes => {
                    // The one comparison of a secret's text (§6.9): it
                    // takes the same time wherever the contents differ. It
                    // returns at once for two lengths, so its time tells
                    // them (see the module's "Secrets").
                    let (Some(p), Some(q)) = (x.reveal(), y.reveal()) else {
                        return Err(malformed);
                    };
                    Ok(verdict(bool::from(p.as_bytes().ct_eq(q.as_bytes()))))
                }
                _ => self.owned(x, y),
            },
            Compare::Json | Compare::Html | Compare::Opaque => self.owned(x, y),
            Compare::List => self.lists(x, y, da, db),
            Compare::Map => self.maps(x, y),
            Compare::Fields => self.fields(x, y, da, db),
            Compare::None => Err(CmpError::NotData { desc: da.id() }),
            // Scalars and abstract types are never named by a header.
            Compare::Bool
            | Compare::Integer
            | Compare::Decimal
            | Compare::Float
            | Compare::Uuid
            | Compare::EnumIndex
            | Compare::Cases => Err(malformed),
        }
    }

    /// The owner is asked from the loop of [`walk`], never from here: an
    /// owned value nested in another then takes a frame, not native stack.
    fn owned(&mut self, x: Val<'v>, y: Val<'v>) -> Result<Ordering, CmpError> {
        self.stack.push(Frame::Owned {
            a: x,
            b: y,
            at: MapCursor::START,
        });
        Ok(Ordering::Equal)
    }

    fn lists(
        &mut self,
        x: Val<'v>,
        y: Val<'v>,
        da: &'v TypeDesc,
        db: &'v TypeDesc,
    ) -> Result<Ordering, CmpError> {
        let (Body::List(la), Body::List(lb)) = (da.body(), db.body()) else {
            return Err(CmpError::Malformed { desc: da.id() });
        };
        // Descriptors of one type have one element slot; checked so that
        // each list is read by a layout it has.
        if la != lb {
            return Err(CmpError::Mismatch);
        }
        let (na, nb) = (x.aux() as usize, y.aux() as usize);
        let (n, tail) = match self.mode {
            Mode::Eq if na != nb => return Ok(verdict(false)),
            Mode::Eq => (na, Ordering::Equal),
            Mode::Ord => (na.min(nb), na.cmp(&nb)),
        };
        let Repr::Scalar(kind) = la.elem().repr else {
            if n == 0 {
                return Ok(tail);
            }
            self.stack.push(Frame::Elems {
                a: x,
                b: y,
                layout: *la,
                i: 0,
                n,
                tail,
            });
            return Ok(Ordering::Equal);
        };
        let bitmap = la.has_bitmap();
        let (cap_a, cap_b) = if bitmap {
            match (x.list_cap(), y.list_cap()) {
                (Some(ca), Some(cb)) => (ca, cb),
                _ => return Err(CmpError::Malformed { desc: da.id() }),
            }
        } else {
            (0, 0)
        };
        if self.mode == Mode::Eq && kind.storage() != Storage::F64 {
            // Equal values have equal bytes (a null element's are zero).
            // SAFETY: both lists have `n` elements of layout `la`, scalars of
            // kind `kind`.
            unsafe {
                mem::debug_check_elems(kind, x, la, cap_a, n);
                mem::debug_check_elems(kind, y, la, cap_b, n);
            }
            // SAFETY: both lists have `n` elements of layout `la`.
            if unsafe { mem::elem_bytes(x, la, n) != mem::elem_bytes(y, la, n) } {
                return Ok(verdict(false));
            }
            if bitmap {
                for w in 0..n.div_ceil(64) {
                    // SAFETY: `w` is below `⌈n ÷ 64⌉`, `n` both lengths.
                    let (p, q) = unsafe {
                        (
                            mem::list_bitmap(x, la, cap_a, n, w),
                            mem::list_bitmap(y, la, cap_b, n, w),
                        )
                    };
                    if p != q {
                        return Ok(verdict(false));
                    }
                }
            }
            return Ok(Ordering::Equal);
        }
        for i in 0..n {
            let o = if bitmap {
                // SAFETY: `i` is below both lengths.
                let present = unsafe {
                    (
                        mem::list_present(x, la, cap_a, i),
                        mem::list_present(y, la, cap_b, i),
                    )
                };
                match present {
                    (false, false) => Ordering::Equal,
                    (false, true) => Ordering::Less,
                    (true, false) => Ordering::Greater,
                    (true, true) => {
                        let off = la.elem_offset(i);
                        // SAFETY: element `i` of both lists is a scalar of
                        // kind `kind`.
                        unsafe { mem::order(kind, x, off, y, off) }
                    }
                }
            } else {
                let off = la.elem_offset(i);
                // SAFETY: as above.
                unsafe { mem::order(kind, x, off, y, off) }
            };
            if o != Ordering::Equal {
                return Ok(o);
            }
        }
        Ok(tail)
    }

    fn maps(&mut self, x: Val<'v>, y: Val<'v>) -> Result<Ordering, CmpError> {
        let (n, m) = (x.aux() as usize, y.aux() as usize);
        if n != m {
            return Ok(verdict(false));
        }
        if n > 0 {
            self.stack.push(Frame::Entries {
                a: x,
                b: y,
                at_a: MapCursor::START,
                at_b: MapCursor::START,
                left: n,
            });
        }
        Ok(Ordering::Equal)
    }

    /// Records, rows, errors and cases. Only equality reaches here: none of
    /// them is ordered.
    fn fields(
        &mut self,
        x: Val<'v>,
        y: Val<'v>,
        da: &'v TypeDesc,
        db: &'v TypeDesc,
    ) -> Result<Ordering, CmpError> {
        let (Some(la), Some(lb)) = (da.fields_layout(), db.fields_layout()) else {
            return Err(CmpError::Malformed { desc: da.id() });
        };
        // Descriptors of one type have one canonical layout (T-RT-01);
        // checked so that both bodies are read by `la`.
        if !ptr::eq(da, db) && !mem::same_placement(la, lb) {
            return Err(CmpError::Mismatch);
        }
        // A body of scalars only: word by word.
        if la.refs().is_empty() {
            // SAFETY: both objects have body `la`, which has no references.
            return Ok(verdict(unsafe { mem::flat_body_eq(x, y, la) }));
        }
        // Same fields present, same `null`s.
        // SAFETY: both objects have body `la`.
        if unsafe { mem::presence_differs(x, y, la) } {
            return Ok(verdict(false));
        }
        // SAFETY: both bodies have layout `la`.
        unsafe {
            mem::debug_check_fields(x, la);
            mem::debug_check_fields(y, la);
        }
        for f in la.fields() {
            if let Repr::Scalar(kind) = f.slot.repr {
                let off = f.offset as usize;
                // SAFETY: field `f` of body `la` is a scalar of kind `kind`
                // in both objects.
                if !unsafe { mem::eq(kind, x, off, y, off) } {
                    return Ok(verdict(false));
                }
            }
        }
        let refs = la.refs();
        for (k, &offset) in refs.iter().enumerate() {
            // SAFETY: `offset` is a reference field of body `la`.
            let (p, q) = unsafe {
                (
                    mem::ref_at(x, offset as usize),
                    mem::ref_at(y, offset as usize),
                )
            };
            if mem::same(p, q) {
                continue;
            }
            if p.is_none() || q.is_none() {
                return Ok(verdict(false));
            }
            self.stack.push(Frame::Refs {
                a: x,
                b: y,
                refs,
                k,
            });
            break;
        }
        Ok(Ordering::Equal)
    }
}

/// What is left to hash of one composite value.
enum HashFrame<'v> {
    /// Reference elements `i..n` of a list.
    Elems {
        v: Val<'v>,
        layout: ListLayout,
        i: usize,
        n: usize,
    },
    /// Reference fields of an object, at `refs[k..]`.
    Refs {
        v: Val<'v>,
        refs: &'v [u32],
        k: usize,
    },
    /// The last `left` entries of a map, from the cursor `at` on.
    Entries {
        v: Val<'v>,
        at: MapCursor,
        left: usize,
    },
    /// A body that its owner hashes, from the cursor `at` on.
    Owned { v: Val<'v>, at: MapCursor },
}

/// The next thing a hash frame asks for.
enum HashStep<'v> {
    /// Hash this part.
    Part(Item<'v>),
    /// Hash this entry.
    Entry(Entry<'v>),
    /// The frame is done.
    Done,
}

impl<'v> HashFrame<'v> {
    fn next<B: Bodies + ?Sized>(
        &mut self,
        bodies: &'v B,
        h: &mut dyn Hasher,
    ) -> Result<HashStep<'v>, CmpError> {
        Ok(match self {
            HashFrame::Elems { v, layout, i, n } => {
                if *i == *n {
                    return Ok(HashStep::Done);
                }
                let offset = layout.elem_offset(*i);
                *i += 1;
                // SAFETY: element `i` is below the list's length, of a
                // layout of reference elements.
                HashStep::Part(mem::item(unsafe { mem::ref_at(*v, offset) }))
            }
            HashFrame::Refs { v, refs, k } => {
                let Some(&offset) = refs.get(*k) else {
                    return Ok(HashStep::Done);
                };
                *k += 1;
                // SAFETY: `offset` is a reference field of the object's
                // body.
                HashStep::Part(mem::item(unsafe { mem::ref_at(*v, offset as usize) }))
            }
            HashFrame::Entries { v, at, left } => {
                if *left == 0 {
                    return Ok(HashStep::Done);
                }
                *left -= 1;
                HashStep::Entry(next_entry(bodies, *v, at)?)
            }
            HashFrame::Owned { v, at } => match bodies.hash_step(*v, at, h)? {
                super::HashStep::Done => HashStep::Done,
                super::HashStep::Nested(x) => HashStep::Part(x),
            },
        })
    }
}

struct HashWalk<'v, 'h, B: ?Sized, H> {
    bodies: &'v B,
    h: &'h mut H,
    stack: SmallVec<[HashFrame<'v>; INLINE_FRAMES]>,
}

/// Feeds `a` into `h`.
pub(super) fn hash<'v, B: Bodies + ?Sized, H: Hasher>(
    bodies: &'v B,
    a: Item<'v>,
    h: &mut H,
) -> Result<(), CmpError> {
    let mut w = HashWalk {
        bodies,
        h,
        stack: SmallVec::new(),
    };
    w.item(a)?;
    while let Some(top) = w.stack.last_mut() {
        match top.next(w.bodies, &mut *w.h)? {
            HashStep::Part(x) => w.item(x)?,
            // What the key leaves to hash waits beneath what the value
            // does: the same order for equal maps, which is all it takes.
            HashStep::Entry((key, value)) => {
                w.item(key)?;
                w.item(value)?;
            }
            HashStep::Done => {
                w.stack.pop();
            }
        }
    }
    Ok(())
}

impl<'v, B: Bodies + ?Sized, H: Hasher> HashWalk<'v, '_, B, H> {
    #[inline]
    fn item(&mut self, a: Item<'v>) -> Result<(), CmpError> {
        match a {
            Item::Null => {
                self.h.write_u8(0);
                Ok(())
            }
            Item::Scalar(s) => {
                hash_scalar(s, self.h);
                Ok(())
            }
            Item::Obj(v) => self.object(v),
        }
    }

    fn object(&mut self, v: Val<'v>) -> Result<(), CmpError> {
        let d = v.desc();
        let malformed = CmpError::Malformed { desc: d.id() };
        match d.compare() {
            Compare::None => Err(CmpError::NotData { desc: d.id() }),
            Compare::Bytes => {
                let bytes = v.bytes().ok_or(malformed)?;
                self.h.write_usize(bytes.len());
                self.h.write(bytes);
                Ok(())
            }
            Compare::ConstantTime => match d.body() {
                Body::Bytes => {
                    self.h.write_u64(SECRET_HASH);
                    Ok(())
                }
                // Its owner may give it hooks, but not a hash that tells
                // something of its contents.
                _ if d.hooks().is_some() => {
                    self.h.write_u64(SECRET_HASH);
                    Ok(())
                }
                _ => self.owned(v),
            },
            Compare::Json | Compare::Html | Compare::Opaque => self.owned(v),
            Compare::List => self.list(v, d),
            Compare::Map => {
                let n = v.aux() as usize;
                self.h.write_usize(n);
                if n > 0 {
                    self.stack.push(HashFrame::Entries {
                        v,
                        at: MapCursor::START,
                        left: n,
                    });
                }
                Ok(())
            }
            Compare::Fields => self.fields(v, d),
            Compare::Bool
            | Compare::Integer
            | Compare::Decimal
            | Compare::Float
            | Compare::Uuid
            | Compare::EnumIndex
            | Compare::Cases => Err(malformed),
        }
    }

    /// As [`Walk::owned`].
    fn owned(&mut self, v: Val<'v>) -> Result<(), CmpError> {
        self.stack.push(HashFrame::Owned {
            v,
            at: MapCursor::START,
        });
        Ok(())
    }

    fn list(&mut self, v: Val<'v>, d: &'v TypeDesc) -> Result<(), CmpError> {
        let Body::List(l) = d.body() else {
            return Err(CmpError::Malformed { desc: d.id() });
        };
        let n = v.aux() as usize;
        self.h.write_usize(n);
        let Repr::Scalar(kind) = l.elem().repr else {
            if n > 0 {
                self.stack.push(HashFrame::Elems {
                    v,
                    layout: *l,
                    i: 0,
                    n,
                });
            }
            return Ok(());
        };
        if kind.storage() == Storage::F64 {
            for i in 0..n {
                // SAFETY: element `i` is below the length, a `float`.
                unsafe { mem::hash(kind, v, l.elem_offset(i), self.h) };
            }
        } else {
            // SAFETY: the list has `n` elements of layout `l`.
            self.h.write(unsafe { mem::elem_bytes(v, l, n) });
        }
        if l.has_bitmap() {
            let cap = v.list_cap().ok_or(CmpError::Malformed { desc: d.id() })?;
            // SAFETY: as above, scalars of kind `kind`, with capacity `cap`.
            unsafe { mem::debug_check_elems(kind, v, l, cap, n) };
            for w in 0..n.div_ceil(64) {
                // SAFETY: `w` is below `⌈n ÷ 64⌉`, `n` the length.
                self.h
                    .write_u64(unsafe { mem::list_bitmap(v, l, cap, n, w) });
            }
        }
        Ok(())
    }

    fn fields(&mut self, v: Val<'v>, d: &'v TypeDesc) -> Result<(), CmpError> {
        let layout = d
            .fields_layout()
            .ok_or(CmpError::Malformed { desc: d.id() })?;
        // SAFETY: `v` names `d`, whose body is `layout`.
        unsafe { mem::debug_check_fields(v, layout) };
        match d.kind() {
            // Equal errors have one descriptor, hence one class (SFI-16's
            // interim reading); equal cases have one index.
            Kind::Error { .. } => self.h.write_u32(d.class),
            Kind::Case { index, .. } => self.h.write_u32(*index),
            _ => {}
        }
        if layout.bit_count() > 0 {
            self.h.write_u32(v.aux());
            for w in 0..layout.bitmap_words() {
                // SAFETY: `w` is below the body's bitmap words.
                self.h.write_u64(unsafe { mem::body_bitmap(v, w) });
            }
        }
        // The canonical placement, which every descriptor of the type
        // shares; never the declaration order.
        let fields = layout.fields();
        for &i in layout.placement() {
            let f = &fields[i as usize];
            if let Repr::Scalar(kind) = f.slot.repr {
                // SAFETY: field `f` of the object's body is a scalar of
                // kind `kind`.
                unsafe { mem::hash(kind, v, f.offset as usize, self.h) };
            }
        }
        let refs = layout.refs();
        if !refs.is_empty() {
            self.stack.push(HashFrame::Refs { v, refs, k: 0 });
        }
        Ok(())
    }
}
