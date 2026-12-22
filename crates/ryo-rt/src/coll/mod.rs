//! Lists, maps and ranges (§5.3, §7.4, §7.6, §7.7, Annex B.1; task
//! T-RT-07).
//!
//! Plain Rust functions that the interpreter and generated code call: they
//! take and return the values of [`crate::abi`] and answer a [`CollError`],
//! which knows its fault. What follows from them without knowing a body, the
//! methods of §26.2 that call a program's functions and the records that
//! bind them, is T-SL-03's.
//!
//! | For | Use |
//! |---|---|
//! | `xs[i]`, `xs[a..b]`, `x in xs` | [`list_get`], [`list_slice`], [`list_contains`] |
//! | `xs[i] = x` and the updating methods of a list | [`ListMut`] |
//! | `m[k]`, `m.has(k)`, reading | [`MapRef`] |
//! | `m[k] = v`, `m.remove(k)`, `m.clear()` | [`MapMut`] |
//! | A map literal, `with`, `without`, `merged` | [`map_from_entries`], [`map_with`], [`map_without`], [`map_merged`] |
//! | Another function that makes a map | [`MapBuilder`], [`AscendingBuilder`] |
//! | `for` | [`ListIter`], [`MapIter`], [`IntRange`] |
//! | `x in a..b`, the bounds of a range | [`range_contains`], [`bounds`] |
//! | A value that outlives the collection | [`list_get_owned`], [`map_get_owned`], [`map_entry_owned`], and the items of [`ListIter`] and [`MapIter`] |
//!
//! # Values
//!
//! A collection is a value (§6.2). The functions that change one take the
//! place that holds it, change the object there if that place has its only
//! count, and otherwise put a changed copy in the place, made once: the
//! copy is the place's alone, so the next change finds it held once. A
//! running `for` is one of the holders, so the first change of the variable
//! inside the loop makes that copy, and the loop goes on over what it began
//! with (§7.7(2)). Nothing asks for a loop to be known.
//!
//! An operation that fails has changed nothing: every check and every
//! comparison, which are what can fail, come before the first write.
//!
//! # Lists
//!
//! The layout is T-RT-01's ([`crate::layout::ListLayout`]), and so is what
//! grows, sorts and reverses one ([`crate::rc::UniqueMut`]). [`ListMut`]
//! adds what makes a loop of `push` cheap: it looks the element type up once
//! and remembers the descriptor of the object it accepted last. Slots that
//! hold no value are zero, `null` elements among them: the equality of
//! lists compares the bytes of scalars.
//!
//! # Maps
//!
//! A map is one block ([`MAP_HOOKS`]), so counts, copies, freezing and
//! release see one object. Its form follows the room it was made with, and
//! not how many entries are in it. With room for at most 32, it is two
//! sorted arrays, the keys and the values, searched by halves: 16 bytes of
//! header, 8 of layout, and what the keys and values take. With more room,
//! it keeps its entries in the order they came and has two indexes behind
//! them, though it may hold few entries or none: a hash table, through
//! which a key finds its entry, and a B+-tree of entry numbers, through
//! which they are walked in ascending key order. The tree keeps beside each
//! number the first eight bytes of the key, in a form that orders as the
//! key does, so most steps down the tree read no key.
//!
//! | Operation | Small | Large |
//! |---|---|---|
//! | Lookup | O(log n) | O(1) |
//! | Next entry in key order | O(1) | O(1) |
//! | Add or remove, held once | at most 32 moves | O(log n), amortised |
//! | Change, shared | one copy of the block, a count of each reference | the same |
//!
//! Lookup and iteration do not allocate. While a map has one holder, an
//! entry put in, replaced or taken out needs a new block in three cases only: the room
//! is used up, and the new block has twice as much; the tree has fewer
//! nodes left than an insertion can take, and is packed anew in a block of
//! the same room; or a removal leaves less than a quarter of a large map's
//! room in use, and the new block has room for twice the entries that are
//! left, and for 32 at least.
//!
//! The hash is SipHash with a key drawn for each process, since keys come
//! from requests. Nothing that a program or a tool sees depends on it: the
//! tree gives every order, and [`crate::cmp`] every equality and hash.
//!
//! Keys compare through a direct path for scalars and byte strings, which
//! agrees with [`crate::cmp::cmp`] on every pair, and through
//! [`crate::cmp`] itself for lists. Of the two zeros of `float`, a map
//! keeps +0 for either ([`crate::cmp::stored_key`], §6.3(6), SFI-122). A list is stored
//! as it is, so one that has -0 and one that has +0 there are one key in two
//! forms: the one that a map has stays, whatever gives the entry a new value
//! (SFI-289).
//!
//! # Ranges
//!
//! There is no object for a range, which is not a value: [`IntRange`] is the
//! state of a loop, [`bounds`] the one place that works out the rule of
//! §7.6(4), and [`range_contains`] two comparisons.
//!
//! # Alternatives rejected
//!
//! - **A sorted array for every map**, as in 0.1: adding a key moves every
//!   entry after it, so a map built in random order costs O(n²).
//! - **A hash table in insertion order, sorted when it is walked**: a walk
//!   would allocate, or write to a map that several workers read.
//! - **A tree alone**: a search in 1,000 entries reads three nodes and
//!   several keys, in 100,000 entries twice as much, mostly from memory that
//!   is not cached. The hash table reads one bucket and one key. It costs
//!   twelve bytes an entry and a second index to change.
//! - **Entries inside the tree's leaves**, without numbers: splitting a leaf
//!   moves keys and values of any width, and the reference slots would lie
//!   all over the block, while the walk of [`crate::rc`] asks for the next
//!   one from an offset alone and gets it here by arithmetic.
//! - **Nodes as objects of their own**, a persistent tree whose copies share
//!   them: a change of a shared map would cost O(log n) and not a copy, but
//!   every node would need a descriptor, a header and counts, and every
//!   small map two objects. Shared maps that change are rare, and the copy
//!   is made once.
//! - **Merging tree nodes that are half empty**: a leaf goes when it is
//!   empty. The nodes a tree can waste are bounded, since it is packed anew
//!   when they run out.
//! - **A faster hash without a key**: chosen keys would then share a bucket.
//! - **Indexes for smaller maps**: up to 32 entries the search by halves
//!   takes less time than the hash, and two arrays a fifth of the memory.
//! - **An iterator that borrows**: a task that waits inside a loop cannot
//!   keep a borrow. The borrowed steps ([`ListIter::next_item`],
//!   [`MapRef::iter`]) are for Rust code that does not wait.
//! - **A `for` that marks the collection as in use**: value semantics needs
//!   no more than a count.
//! - **Clamped ranges and indexes from the end**, as in 0.1: §7.6(4) makes
//!   both a fault.

#![warn(missing_docs)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod error;
mod key;
mod list;
mod map;
mod range;
mod raw;
pub mod testing;

pub use error::CollError;
pub use list::{
    ListIter, ListMut, list_contains, list_get, list_get_owned, list_position, list_slice,
    list_with_capacity,
};
pub use map::{
    AscendingBuilder, MAP_HOOKS, MapBuilder, MapEntries, MapIter, MapMut, MapRef, map_empty,
    map_entry_owned, map_from_entries, map_get_owned, map_merged, map_with, map_without,
};
pub use range::{IntRange, RangeEnd, bounds, range_contains};
