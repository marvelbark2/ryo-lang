//! Atoms: the state that the turns of one process share (§11.7).
//!
//! The value that programs pass around is a small object with the atom's
//! number. What the atom holds is in [`Atoms`], a service that all workers of
//! a process share. [`FUNCTIONS`] and [`TYPES`] are the records of the
//! natives and of the type `Atom`, for the table that binds them; `sleep`,
//! the native that only waits, is among them.
//!
//! # What an atom holds
//!
//! A value of an atom outlives the turn that stored it and is read by all
//! workers. It is a copy outside every region: `null` and a scalar as they
//! are, an object frozen in a heap of its own ([`crate::region::FrozenHeap`]),
//! which goes when the atom has another value and the last reader is done. So
//! each value that is an object takes a chunk of at least 4 KiB, and storing
//! one costs an allocation of that size and a copy; reading a scalar and
//! storing one allocate nothing.
//!
//! The values point into the image's [`DescTable`]. [`Atoms`] keeps that alive,
//! and refuses, with the fault `internal`, a context of another table.
//!
//! # Locks
//!
//! Each atom has a lock of its own, held while a value is exchanged or a count
//! of it is taken, never while a value is copied, a value is dropped or Ryo
//! code runs. `get` copies the value into the region afterwards. `update`
//! reads and calls its function, and stores what that gives. If the atom was
//! changed meanwhile it does not store, but calls the function again with the
//! value of that moment (§11.7(2)). The function may wait. If it fails, nothing
//! is stored. If it stores in the atom itself, there would be no end to that:
//! the call that does is the fault `internal`.
//!
//! An atom is a handle for the compiler (§6.1), and it refuses to compare, to
//! encode or to store one. At run time its class is
//! [`OpaqueClass::Function`], as that of a pattern is
//! ([`crate::text::literal`]): a top-level `let` holds it, which every worker
//! reads.
//!
//! # Alternatives rejected
//!
//! - **One frozen heap for all values**: it frees nothing before it is
//!   dropped, so an atom that counts would take all memory in the end.
//! - **Values encoded as bytes**: every read would build the value anew
//!   through its codec, which not every type of data has.
//! - **The lock held during `update`**: the function may wait, and a second
//!   `update` in it would block the worker instead of failing.
//! - **Comparing the values to see whether somebody has stored since**: it
//!   costs a walk through both. A count of the stores says the same.
//! - **An object that points at its atom**: safe code could not follow it, and
//!   nothing would show that the service outlives the value.

#![warn(missing_docs)]
#![warn(clippy::undocumented_unsafe_blocks)]

pub mod natives;

use core::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

pub use natives::{FUNCTIONS, TYPES};

use crate::abi::{Fault, FaultKind, NativeCx, NewBody, Owned, Val, Value};
use crate::desc::{DescTable, OpaqueClass, OwnerHooks, TypeDesc};
use crate::layout::Scalar;
use crate::rc::copy_out;
use crate::region::{FrozenHeap, RegionHost, Shared};
use crate::signal::node::AtomId;
use crate::task::Task;

/// The class of the type `Atom`, for its registration record.
pub const CLASS: OpaqueClass = OpaqueClass::Function;

/// The hooks of the type `Atom`, for its registration record. They are also
/// how this module knows that type: give them to no other.
pub static HOOKS: OwnerHooks = OwnerHooks::slots();

/// An object outside every region, in a heap of its own.
///
/// The order of the fields is that in which they are dropped.
struct Held {
    value: Shared<'static>,
    /// Holds the object. The lifetime is a stand-in for that of this struct.
    _heap: FrozenHeap<'static>,
    /// Keeps what the heap borrows.
    _descs: Arc<DescTable>,
}

impl Held {
    /// A copy of `v`. It is made in an [`Arc`], since a value that borrows
    /// what it owns must not be passed to the function that drops it.
    fn copy(v: Val<'_>, descs: &Arc<DescTable>) -> Result<Arc<Held>, Fault> {
        // SAFETY: the table is alive and unchanged as long as an `Arc` of it
        // is, wherever that is moved. The struct made below has one, which it
        // drops after the heap that keeps this borrow. The heap gives the
        // borrow to nobody: this module, which alone sees the struct, never
        // asks it.
        let borrowed: &'static DescTable = unsafe { &*Arc::as_ptr(descs) };
        let heap = FrozenHeap::new(borrowed);
        let value = heap
            .freeze(v)
            .map_err(|e| internal(format!("an atom cannot hold a value: {e}")))?;
        // SAFETY: only the lifetime changes. It stands for the borrow of the
        // heap, whose objects stay where they are, unchanged, until it is
        // dropped, wherever the heap itself is moved. `Held` owns the heap,
        // and `Held::val` lends the value for no longer than itself.
        let value = unsafe { core::mem::transmute::<Shared<'_>, Shared<'static>>(value) };
        Ok(Arc::new(Held {
            value,
            _heap: heap,
            _descs: descs.clone(),
        }))
    }

    fn val(&self) -> Val<'_> {
        self.value.val()
    }
}

/// What an atom holds.
#[derive(Clone)]
enum Kept {
    Null,
    Scalar(Scalar),
    Object(Arc<Held>),
}

struct Cell {
    value: Kept,
    /// How often a value was stored.
    stores: u64,
}

/// The atoms of one process: a service that every worker and turn has the same
/// one of. A clone is the same.
#[derive(Clone)]
pub struct Atoms(Arc<Inner>);

struct Inner {
    cells: RwLock<Vec<Mutex<Cell>>>,
    descs: Arc<DescTable>,
}

fn internal(message: impl Into<std::borrow::Cow<'static, str>>) -> Fault {
    Fault::new(FaultKind::Internal, message)
}

/// Whether `desc` is an `Atom` type of the image that `cx` runs.
fn is_atom(cx: &NativeCx<'_, '_>, desc: &TypeDesc) -> bool {
    desc.hooks().is_some_and(|h| core::ptr::eq(h, &HOOKS)) && cx.descs().contains(desc)
}

/// The atom of this number, of an [`Atoms`] that has it.
#[derive(Clone)]
struct Atom {
    all: Atoms,
    index: u32,
}

/// The value of an atom at one moment.
struct Seen {
    value: Kept,
    stores: u64,
}

impl Atoms {
    /// No atoms yet, for values of the types `descs`.
    pub fn new(descs: Arc<DescTable>) -> Atoms {
        Atoms(Arc::new(Inner {
            cells: RwLock::default(),
            descs,
        }))
    }

    /// How many atoms there are.
    pub fn len(&self) -> usize {
        let cells = self.0.cells.read();
        cells.unwrap_or_else(PoisonError::into_inner).len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The service that the turn of `cx` carries.
    fn of(cx: &NativeCx<'_, '_>) -> Result<Atoms, Fault> {
        let atoms = cx
            .service::<Atoms>()
            .ok_or_else(|| internal("the turn carries no atoms"))?;
        if !core::ptr::eq(&*atoms.0.descs, cx.descs()) {
            return Err(internal("the atoms are those of another image"));
        }
        Ok(atoms.clone())
    }

    /// Adds an atom that holds a copy of `initial`, and gives the object that
    /// stands for it, of the type `desc`.
    fn add<'r>(
        cx: &mut NativeCx<'_, 'r>,
        desc: &'r TypeDesc,
        initial: &Value<'r>,
    ) -> Result<Owned<'r>, Fault> {
        if !is_atom(cx, desc) {
            return Err(internal("an atom is made for another type"));
        }
        let atoms = Atoms::of(cx)?;
        let value = atoms.keep(initial)?;
        let mut body =
            NewBody::new(cx, desc, 0, size_of::<u32>()).map_err(|e| internal(e.to_string()))?;
        let index = {
            let cells = atoms.0.cells.write();
            let mut cells = cells.unwrap_or_else(PoisonError::into_inner);
            cells.push(Mutex::new(Cell { value, stores: 0 }));
            u32::try_from(cells.len() - 1).map_err(|_| internal("too many atoms"))?
        };
        body.bytes_mut().copy_from_slice(&index.to_le_bytes());
        Ok(body.finish())
    }

    /// A copy of `v` outside its region.
    fn keep(&self, v: &Value<'_>) -> Result<Kept, Fault> {
        match v {
            Value::Void => Err(internal("an atom of nothing")),
            Value::Null => Ok(Kept::Null),
            Value::Scalar(s) => Ok(Kept::Scalar(*s)),
            Value::Obj(o) => Held::copy(o.val(), &self.0.descs).map(Kept::Object),
        }
    }
}

impl Atom {
    /// The atom that the object `v` stands for.
    fn of(cx: &NativeCx<'_, '_>, v: Val<'_>) -> Result<Atom, Fault> {
        let index = is_atom(cx, v.desc())
            .then(|| v.body_bytes()?.try_into().ok().map(u32::from_le_bytes))
            .flatten()
            .ok_or_else(|| internal("not an atom"))?;
        let all = Atoms::of(cx)?;
        if index as usize >= all.len() {
            return Err(internal("the process has no such atom"));
        }
        Ok(Atom { all, index })
    }

    /// Which atom this is, among those of all services.
    fn id(&self) -> AtomId {
        (Arc::as_ptr(&self.all.0).addr(), self.index)
    }

    /// Refuses the function of an `update` of this atom, which would change
    /// what the `update` is about to replace.
    fn may_be_stored_to(&self, cx: &NativeCx<'_, '_>) -> Result<(), Fault> {
        match cx.task() {
            Some(task) if task.0.node.is_updating(self.id()) => Err(internal(
                "the function of an `update` stores in the same atom",
            )),
            _ => Ok(()),
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut Cell) -> T) -> T {
        let cells = self.all.0.cells.read();
        let cells = cells.unwrap_or_else(PoisonError::into_inner);
        // Nothing that can panic runs while it is held.
        let mut cell: MutexGuard<'_, Cell> = cells[self.index as usize]
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        f(&mut cell)
    }

    fn look(&self) -> Seen {
        self.with(|cell| Seen {
            value: cell.value.clone(),
            stores: cell.stores,
        })
    }

    /// Stores `value`, if `seen` is given only when nobody has stored since.
    /// Says whether it has.
    fn store(&self, value: Kept, seen: Option<&Seen>) -> bool {
        // The one that is not needed any more is dropped here, when the lock
        // is free again.
        let (stored, _dropped) = self.with(|cell| {
            if seen.is_some_and(|s| s.stores != cell.stores) {
                return (false, value);
            }
            cell.stores += 1;
            (true, core::mem::replace(&mut cell.value, value))
        });
        stored
    }
}

impl Seen {
    /// A copy of the value in the region of `task`.
    fn copy<'r>(&self, task: &Task<'r>) -> Result<Value<'r>, Fault> {
        Ok(match &self.value {
            Kept::Null => Value::Null,
            Kept::Scalar(s) => Value::Scalar(*s),
            Kept::Object(held) => {
                let host = RegionHost::new(task.region(), task.descs());
                let copy = copy_out(held.val(), &host, &[]);
                Value::Obj(copy.map_err(|e| internal(e.to_string()))?)
            }
        })
    }
}

impl fmt::Debug for Atoms {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Atoms").field(&self.len()).finish()
    }
}
