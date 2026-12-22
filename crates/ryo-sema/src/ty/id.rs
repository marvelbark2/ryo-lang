//! Dense typed ids, and the two containers indexed by them.

use std::fmt;
use std::hash::Hash;
use std::marker::PhantomData;
use std::ops::{Index, IndexMut};

/// An id that is a dense number of one kind of thing.
pub trait Id: Copy + Eq + Ord + Hash + fmt::Debug {
    /// The id with number `index`, counted from 0.
    ///
    /// # Panics
    ///
    /// If `index` is `u32::MAX` or more.
    fn new(index: usize) -> Self;

    /// The id's number, counted from 0.
    fn index(self) -> usize;
}

macro_rules! ids {
    ($($(#[$meta:meta])* $name:ident;)*) => {$(
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(std::num::NonZeroU32);

        impl $crate::ty::Id for $name {
            fn new(index: usize) -> $name {
                let number = u32::try_from(index).ok().and_then(|n| n.checked_add(1));
                let number = number.and_then(std::num::NonZeroU32::new);
                $name(number.expect(concat!("too many of ", stringify!($name))))
            }

            #[inline]
            fn index(self) -> usize {
                self.0.get() as usize - 1
            }
        }

        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}({})", stringify!($name), $crate::ty::Id::index(*self))
            }
        }
    )*};
}
pub(crate) use ids;

ids! {
    /// A definition: a declaration of a package or of the library, or a
    /// function of a client. It is known before its contents are.
    DefId;
    /// A place in a header where an expression stands: a default, an
    /// invariant, a policy, an option, an `in` scope or a guard. Its checked
    /// form is a body.
    SiteId;
    /// A site together with the type arguments it is used with, interned by
    /// [`Types::site_use`](super::Types::site_use).
    SiteUse;
    /// A condition of a refinement, interned by
    /// [`Types::condition_id`](super::Types::condition_id).
    Cond;
}

/// A vector indexed by an id: the thing with number *n* stands at place *n*.
#[derive(Clone, PartialEq, Eq)]
pub struct IdVec<I, T> {
    items: Vec<T>,
    marker: PhantomData<fn(I)>,
}

impl<I: Id, T> IdVec<I, T> {
    /// An empty vector.
    #[must_use]
    pub const fn new() -> IdVec<I, T> {
        IdVec {
            items: Vec::new(),
            marker: PhantomData,
        }
    }

    /// Adds `item` and returns its id.
    pub fn push(&mut self, item: T) -> I {
        let id = I::new(self.items.len());
        self.items.push(item);
        id
    }

    /// The item of `id`, or `None` for an id of another program or body.
    #[must_use]
    pub fn get(&self, id: I) -> Option<&T> {
        self.items.get(id.index())
    }

    /// How many items there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The items with their ids, in the order of the ids.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (I, &T)> + ExactSizeIterator {
        self.items
            .iter()
            .enumerate()
            .map(|(n, item)| (I::new(n), item))
    }

    /// The items with their ids, in the order of the ids.
    pub fn iter_mut(&mut self) -> impl DoubleEndedIterator<Item = (I, &mut T)> + ExactSizeIterator {
        self.items
            .iter_mut()
            .enumerate()
            .map(|(n, item)| (I::new(n), item))
    }

    /// The ids, in order.
    pub fn ids(&self) -> impl DoubleEndedIterator<Item = I> + ExactSizeIterator + use<I, T> {
        (0..self.items.len()).map(I::new)
    }

    /// The bytes allocated for the items themselves, over capacity.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        self.items.capacity() * size_of::<T>()
    }

    pub(crate) fn into_items(self) -> Vec<T> {
        self.items
    }
}

impl<I: Id, T> Default for IdVec<I, T> {
    fn default() -> IdVec<I, T> {
        IdVec::new()
    }
}

impl<I: Id, T> From<Vec<T>> for IdVec<I, T> {
    fn from(items: Vec<T>) -> IdVec<I, T> {
        IdVec {
            items,
            marker: PhantomData,
        }
    }
}

impl<I: Id, T> Index<I> for IdVec<I, T> {
    type Output = T;

    #[inline]
    fn index(&self, id: I) -> &T {
        &self.items[id.index()]
    }
}

impl<I: Id, T> IndexMut<I> for IdVec<I, T> {
    #[inline]
    fn index_mut(&mut self, id: I) -> &mut T {
        &mut self.items[id.index()]
    }
}

impl<I: Id, T: fmt::Debug> fmt::Debug for IdVec<I, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

/// Values by id, for facts that are known of some things only: the plan of a
/// query, what one call can do, what a `sudo` reaches.
///
/// It is a vector, so reading is one index and iterating follows the ids.
#[derive(Clone, PartialEq, Eq)]
pub struct IdMap<I, V> {
    values: Vec<Option<V>>,
    marker: PhantomData<fn(I)>,
}

impl<I: Id, V> IdMap<I, V> {
    /// An empty map.
    #[must_use]
    pub const fn new() -> IdMap<I, V> {
        IdMap {
            values: Vec::new(),
            marker: PhantomData,
        }
    }

    /// The value of `id`, if it has one.
    #[must_use]
    pub fn get(&self, id: I) -> Option<&V> {
        self.values.get(id.index()).and_then(Option::as_ref)
    }

    /// The value of `id`, if it has one.
    pub fn get_mut(&mut self, id: I) -> Option<&mut V> {
        self.values.get_mut(id.index()).and_then(Option::as_mut)
    }

    /// Gives `id` a value and returns the one it had.
    pub fn insert(&mut self, id: I, value: V) -> Option<V> {
        if self.values.len() <= id.index() {
            self.values.resize_with(id.index() + 1, || None);
        }
        self.values[id.index()].replace(value)
    }

    /// Takes the value of `id` away.
    pub fn remove(&mut self, id: I) -> Option<V> {
        self.values.get_mut(id.index()).and_then(Option::take)
    }

    /// Whether `id` has a value.
    #[must_use]
    pub fn contains(&self, id: I) -> bool {
        self.get(id).is_some()
    }

    /// Whether no id has a value.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.values.iter().all(Option::is_none)
    }

    /// The ids that have a value, with it, in the order of the ids.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (I, &V)> {
        self.values
            .iter()
            .enumerate()
            .filter_map(|(n, v)| Some((I::new(n), v.as_ref()?)))
    }
}

impl<I: Id, V> Default for IdMap<I, V> {
    fn default() -> IdMap<I, V> {
        IdMap::new()
    }
}

impl<I: Id, V> FromIterator<(I, V)> for IdMap<I, V> {
    fn from_iter<T: IntoIterator<Item = (I, V)>>(pairs: T) -> IdMap<I, V> {
        let mut map = IdMap::new();
        for (id, value) in pairs {
            map.insert(id, value);
        }
        map
    }
}

impl<I: Id, V: fmt::Debug> fmt::Debug for IdMap<I, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}
