//! Size classes: the sizes a region hands out, and the free list each
//! size belongs to.
//!
//! Every object size is a multiple of 8 of at least 16 ([`HEADER_SIZE`],
//! [`OBJECT_ALIGN`]). Up to [`SMALL_MAX`] every multiple of 8 is a class of
//! its own, so a small object wastes nothing; above it, each doubling is cut
//! into four classes, so a medium object wastes less than a quarter of its
//! size. Objects above [`MEDIUM_MAX`] are large: each is its own system
//! allocation, outside the chunks.

use crate::layout::{HEADER_SIZE, OBJECT_ALIGN};

/// The smallest object: a header with no body.
pub const MIN_SIZE: usize = HEADER_SIZE;
/// The largest size of the exact classes (one per multiple of 8).
pub const SMALL_MAX: usize = 256;
/// The largest size served from chunks; larger objects are large.
pub const MEDIUM_MAX: usize = 32 * 1024;

/// Classes of the multiples of 8 from 16 to [`SMALL_MAX`].
const SMALL_CLASSES: usize = (SMALL_MAX - MIN_SIZE) / OBJECT_ALIGN + 1;
/// log2 of [`SMALL_MAX`].
const SMALL_SHIFT: u32 = SMALL_MAX.trailing_zeros();
/// Classes between [`SMALL_MAX`] and [`MEDIUM_MAX`]: four per doubling.
const MEDIUM_CLASSES: usize = 4 * (MEDIUM_MAX.trailing_zeros() - SMALL_SHIFT) as usize;
/// The number of size classes, small and medium.
pub const CLASS_COUNT: usize = SMALL_CLASSES + MEDIUM_CLASSES;

const _: () = {
    assert!(SMALL_MAX.is_power_of_two() && MEDIUM_MAX.is_power_of_two());
    assert!(SMALL_CLASSES == 31);
    assert!(MEDIUM_CLASSES == 28);
};

/// The class of an object of `size` bytes (a multiple of 8, from 16 to
/// [`MEDIUM_MAX`]): the smallest class whose size is at least `size`.
#[inline]
pub(crate) const fn class_of(size: usize) -> usize {
    debug_assert!(size >= MIN_SIZE && size <= MEDIUM_MAX && size.is_multiple_of(OBJECT_ALIGN));
    if size <= SMALL_MAX {
        return (size - MIN_SIZE) / OBJECT_ALIGN;
    }
    // 2^p < size <= 2^(p+1), cut into four steps of 2^(p-2).
    let p = usize::BITS - 1 - (size - 1).leading_zeros();
    let base = 1usize << p;
    let step = base >> 2;
    let k = (size - base).div_ceil(step); // 1..=4
    SMALL_CLASSES + 4 * (p - SMALL_SHIFT) as usize + k - 1
}

/// The size of class `c`.
#[inline]
pub(crate) const fn class_size(c: usize) -> usize {
    debug_assert!(c < CLASS_COUNT);
    if c < SMALL_CLASSES {
        return MIN_SIZE + c * OBJECT_ALIGN;
    }
    let m = c - SMALL_CLASSES;
    let p = SMALL_SHIFT as usize + m / 4;
    let k = m % 4 + 1;
    (1 << p) + k * (1 << (p - 2))
}

/// The largest class whose size is at most `size` (a multiple of 8), or
/// `None` below [`MIN_SIZE`]: where the unused end of a chunk goes.
#[inline]
pub(crate) const fn floor_class(size: usize) -> Option<usize> {
    if size < MIN_SIZE {
        return None;
    }
    if size >= MEDIUM_MAX {
        return Some(CLASS_COUNT - 1);
    }
    let c = class_of(size);
    if class_size(c) <= size {
        Some(c)
    } else {
        Some(c - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_size_maps_to_the_smallest_class_that_holds_it() {
        let mut prev = 0;
        for c in 0..CLASS_COUNT {
            let s = class_size(c);
            assert!(s > prev, "class sizes increase");
            assert_eq!(s % OBJECT_ALIGN, 0);
            assert_eq!(class_of(s), c, "a class size is its own class");
            prev = s;
        }
        assert_eq!(class_size(0), MIN_SIZE);
        assert_eq!(class_size(CLASS_COUNT - 1), MEDIUM_MAX);
        for size in (MIN_SIZE..=MEDIUM_MAX).step_by(OBJECT_ALIGN) {
            let c = class_of(size);
            assert!(class_size(c) >= size);
            assert!(c == 0 || class_size(c - 1) < size, "smallest such class");
            // Waste: nothing up to SMALL_MAX, under a quarter above it.
            if size <= SMALL_MAX {
                assert_eq!(class_size(c), size);
            } else {
                assert!((class_size(c) - size) * 4 < size, "{size}");
            }
        }
    }

    #[test]
    fn floor_class_is_the_largest_class_that_fits() {
        assert_eq!(floor_class(8), None);
        for size in (MIN_SIZE..=MEDIUM_MAX + 64).step_by(OBJECT_ALIGN) {
            let c = floor_class(size).unwrap();
            assert!(class_size(c) <= size);
            assert!(c + 1 == CLASS_COUNT || class_size(c + 1) > size);
        }
    }
}
