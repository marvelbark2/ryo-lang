//! For the tests of this crate and of its consumers: checks of a
//! collection's own rules, and the size of its block.
//!
//! Like [`crate::cmp::testing`], it is not part of any runtime path: a check
//! reads everything, allocates, and says in words what is wrong.

use super::{CollError, map};
use crate::abi::{Item, Val};
use crate::desc::Body;
use crate::layout::{HEADER_SIZE, Repr};
use crate::rc::copy::list_cap;

/// Checks everything that a map must keep: entries in strictly ascending key
/// order, each found by a search for its key, indexes that name every entry
/// once, and nothing left in a slot that holds no value.
pub fn check_map(v: Val<'_>) -> Result<(), String> {
    map::check(v)
}

/// Checks what a list must keep: a length within its capacity, and zero
/// bytes with a clear bit in every slot that holds no value: lists of
/// scalars are compared by their bytes.
pub fn check_list(v: Val<'_>) -> Result<(), String> {
    let Body::List(l) = v.desc().body() else {
        return Err("not a list".to_owned());
    };
    let len = v.aux() as usize;
    // SAFETY: a list, as just seen.
    let cap = unsafe { list_cap(v.as_ptr()) };
    if len > cap {
        return Err(format!("{len} elements in room for {cap}"));
    }
    let bytes = v.as_ptr().as_ptr().cast::<u8>().cast_const();
    let size = l.elem_size();
    for i in 0..cap {
        let holds = i < len && !matches!(v.list_get(i), None | Some(Item::Null));
        // SAFETY: element `i`, below the capacity, lies inside the list,
        // whose every byte is initialised.
        let slot = unsafe { core::slice::from_raw_parts(bytes.add(l.elem_offset(i)), size) };
        if !holds && slot.iter().any(|&b| b != 0) {
            return Err(format!("element {i} holds no value and is not zero"));
        }
        if l.has_bitmap() && matches!(l.elem().repr, Repr::Scalar(_)) {
            // SAFETY: the bitmap has a bit for every element below the
            // capacity.
            let word = unsafe {
                let words = bytes.add(l.bitmap_offset(cap)).cast::<u64>();
                words.add(i / 64).read()
            };
            if (word >> (i % 64) & 1 == 1) != holds {
                return Err(format!("the bit of element {i} is not what it holds"));
            }
        }
    }
    Ok(())
}

/// The block of a map.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct MapBlock {
    /// How many entries it has room for.
    pub capacity: usize,
    /// Its size, the header included.
    pub bytes: usize,
    /// Whether it has indexes: a small map is two sorted
    /// arrays.
    pub indexed: bool,
}

/// The block of the map `v`.
pub fn map_block(v: Val<'_>) -> Result<MapBlock, CollError> {
    let block = map::block(v)?;
    debug_assert!(block.bytes >= HEADER_SIZE);
    Ok(block)
}
