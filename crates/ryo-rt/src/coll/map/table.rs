//! The hash index of a large map: from a key to its entry, whatever the
//! order. Open addressing with linear probing over buckets of eight bytes.
//!
//! A bucket keeps the hash beside the entry's number, so a probe reads the
//! key only where the whole hash agrees, and a map that moves to a larger
//! block fills the new table without reading a key.

/// One place of the table. All zero is an empty one.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(C)]
pub(super) struct Bucket {
    hash: u32,
    /// The entry's number plus one, or zero.
    entry: u32,
}

/// How many buckets a map with room for `cap` entries has: at most two of
/// three are taken.
#[inline]
pub(super) const fn buckets(cap: usize) -> usize {
    cap + cap / 2
}

/// Where the search for `hash` begins in a table of `n` buckets.
#[inline]
fn home(hash: u32, n: usize) -> usize {
    ((u64::from(hash) * n as u64) >> 32) as usize
}

/// The bucket after `i`, the first after the last.
#[inline]
fn after(i: usize, n: usize) -> usize {
    if i + 1 == n { 0 } else { i + 1 }
}

/// The entry with this hash for which `is` answers yes.
#[inline]
pub(super) fn find<E>(
    table: &[Bucket],
    hash: u32,
    mut is: impl FnMut(u32) -> Result<bool, E>,
) -> Result<Option<u32>, E> {
    let mut i = home(hash, table.len());
    loop {
        let b = table[i];
        if b.entry == 0 {
            return Ok(None);
        }
        if b.hash == hash && is(b.entry - 1)? {
            return Ok(Some(b.entry - 1));
        }
        i = after(i, table.len());
    }
}

/// Adds the entry `id`, which the table does not have. There is an empty
/// bucket.
pub(super) fn insert(table: &mut [Bucket], hash: u32, id: u32) {
    let mut i = home(hash, table.len());
    while table[i].entry != 0 {
        i = after(i, table.len());
    }
    table[i] = Bucket {
        hash,
        entry: id + 1,
    };
}

/// The bucket of the entry `id`, which the table has under `hash`.
fn bucket_of(table: &[Bucket], hash: u32, id: u32) -> usize {
    let mut i = home(hash, table.len());
    let wanted = Bucket {
        hash,
        entry: id + 1,
    };
    while table[i] != wanted {
        assert!(table[i].entry != 0, "an entry missing from the table");
        i = after(i, table.len());
    }
    i
}

/// Gives the entry `from` the number `to`.
pub(super) fn renumber(table: &mut [Bucket], hash: u32, from: u32, to: u32) {
    let i = bucket_of(table, hash, from);
    table[i].entry = to + 1;
}

/// Takes the entry `id` out. The entries after it that a search would no
/// longer reach move up, so no mark is left behind.
pub(super) fn remove(table: &mut [Bucket], hash: u32, id: u32) {
    let n = table.len();
    let mut hole = bucket_of(table, hash, id);
    let mut i = hole;
    loop {
        i = after(i, n);
        let b = table[i];
        if b.entry == 0 {
            break;
        }
        // How far `b` lies from its home, and how far from the hole: it can
        // move there if its search begins at the hole or before it.
        let from_home = (i + n - home(b.hash, n)) % n;
        let from_hole = (i + n - hole) % n;
        if from_home >= from_hole {
            table[hole] = b;
            hole = i;
        }
    }
    table[hole] = Bucket::default();
}

/// Fills an empty table with the entries of another.
pub(super) fn refill(table: &mut [Bucket], from: &[Bucket]) {
    for b in from.iter().filter(|b| b.entry != 0) {
        insert(table, b.hash, b.entry - 1);
    }
}

/// Every entry's number and hash, in no order that means anything.
pub(super) fn entries(table: &[Bucket]) -> impl Iterator<Item = (u32, u32)> + '_ {
    table
        .iter()
        .filter(|b| b.entry != 0)
        .map(|b| (b.entry - 1, b.hash))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Entries that share their homes and cross the end of the table: each
    /// stays reachable while others come and go.
    #[test]
    #[cfg_attr(miri, ignore = "slow, and no unsafe code runs")]
    fn removal_keeps_every_other_entry_reachable() {
        const N: usize = 13;
        // Hashes that all begin in the last two buckets.
        let hash = |id: u32| u32::MAX - (id * 7919) % 600_000_000;
        for gone in 0..8u32 {
            for second in (0..8).filter(|&s| s != gone) {
                let mut t = [Bucket::default(); N];
                for id in 0..8 {
                    insert(&mut t, hash(id), id);
                }
                remove(&mut t, hash(gone), gone);
                remove(&mut t, hash(second), second);
                for id in 0..8 {
                    let found = find::<()>(&t, hash(id), |e| Ok(e == id)).unwrap();
                    let stays = id != gone && id != second;
                    assert_eq!(found, stays.then_some(id), "{gone} {second}: {id}");
                }
                assert_eq!(entries(&t).count(), 6);
            }
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "slow, and no unsafe code runs")]
    fn a_refilled_table_holds_the_same_entries() {
        let mut small = [Bucket::default(); 24];
        let hash = |id: u32| id.wrapping_mul(0x9e37_79b9);
        for id in 0..16 {
            insert(&mut small, hash(id), id);
        }
        renumber(&mut small, hash(3), 3, 40);
        let mut large = [Bucket::default(); 48];
        refill(&mut large, &small);
        for id in (0..16).filter(|&i| i != 3) {
            assert_eq!(find::<()>(&large, hash(id), |e| Ok(e == id)), Ok(Some(id)));
        }
        assert_eq!(find::<()>(&large, hash(3), |e| Ok(e == 40)), Ok(Some(40)));
        let mut seen: Vec<_> = entries(&large).map(|(id, _)| id).collect();
        seen.sort_unstable();
        assert_eq!(seen.len(), 16);
        assert!(seen.contains(&40) && !seen.contains(&3));
    }
}
