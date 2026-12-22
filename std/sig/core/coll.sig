prelude coll

# Lists and maps (§26.2), with the methods that update a variable (Annex B.1).
# T-SL-03 binds them.
#
# Symbols, here and in every file of this directory: `std_`, the file's label
# or module, `_`, the entry's name, or the type's name in snake case. Where the
# file holds a name more than once, each of them ends with `_` and the type of
# its first parameter: `std_coll_len_list`, `std_coll_len_map`.
#
# All are native, also those that only walk a list and call the function they
# are given: `find`, `any`, `every`, `count` and `fold`. A `prelude` body would
# make that call through its own parameter, and such a call can always wait
# (D-47). Every caller could then wait too, even with a function that cannot,
# and would lose the direct form of a call.
#
# A list, map or text past the size limit is the fault `overflow` in whichever
# function makes it (SF-12, SFI-142). The entries do not repeat that.
#
# How often a function is called that picks a sort key is not fixed (SFI-57).
# What a function argument throws is added at the call (SFI-72), so the entries
# that take one say `errors none`.

# --- Lists ---

/// The number of elements.
fn len<T>(xs: [T]) -> int
    effects none
    errors none
    native std_coll_len_list

/// Whether the list has no element.
fn is_empty<T>(xs: [T]) -> bool
    effects none
    errors none
    native std_coll_is_empty_list

/// The first element, or `null` if there is none.
fn first<T>(xs: [T]) -> T?
    effects none
    errors none
    native std_coll_first

/// The last element, or `null` if there is none.
fn last<T>(xs: [T]) -> T?
    effects none
    errors none
    native std_coll_last

/// Whether some element equals `x` by content (§6.3).
fn contains<T: data>(xs: [T], x: T) -> bool
    effects none
    errors none
    native std_coll_contains

/// The position of the first element equal to `x`, counted from zero, or
/// `null` if none is.
fn index_of<T: data>(xs: [T], x: T) -> int?
    effects none
    errors none
    native std_coll_index_of

/// What `f` yields for each element, in the same order.
fn map<T, U>(xs: [T], f: (T) -> U) -> [U]
    effects none
    errors none
    native std_coll_map

/// The lists that `f` yields for the elements, joined into one.
fn flat_map<T, U>(xs: [T], f: (T) -> [U]) -> [U]
    effects none
    errors none
    native std_coll_flat_map

/// The elements that `f` accepts, in the same order.
fn filter<T>(xs: [T], f: (T) -> bool) -> [T]
    effects none
    errors none
    native std_coll_filter_list

/// The first element that `f` accepts, or `null`. Later ones are not tried.
fn find<T>(xs: [T], f: (T) -> bool) -> T?
    effects none
    errors none
    native std_coll_find

/// Whether `f` accepts at least one element. Stops at the first it accepts.
fn any<T>(xs: [T], f: (T) -> bool) -> bool
    effects none
    errors none
    native std_coll_any

/// Whether `f` accepts all elements, as it does for an empty list. Stops at
/// the first it refuses.
fn every<T>(xs: [T], f: (T) -> bool) -> bool
    effects none
    errors none
    native std_coll_every

/// How many elements `f` accepts.
fn count<T>(xs: [T], f: (T) -> bool) -> int
    effects none
    errors none
    native std_coll_count

# §26.2 gives the parameters of `f` in words only: the running value, then the
# element. The block of `conn.fold` has the same order (§16.4).
/// Carries a value through the list: `f` gets the value so far and the next
/// element, and yields the new value. An empty list yields `initial`.
fn fold<T, U>(xs: [T], initial: U, f: (U, T) -> U) -> U
    effects none
    errors none
    native std_coll_fold

# SFI-83: the result has the base type of the elements, which the checker
# gives by the entry's name.
/// The elements added up; zero for an empty list. For `int` and `decimal`, a
/// sum outside the range is the fault `overflow` (§6.4, §6.5); one of `float`
/// can become an infinity (§6.6).
fn sum<T: number>(xs: [T]) -> T
    effects none
    errors none
    native std_coll_sum

/// The least element in the order of §6.3, or `null` for an empty list.
fn min<T: ordered>(xs: [T]) -> T?
    effects none
    errors none
    native std_coll_min

/// The greatest element in the order of §6.3, or `null` for an empty list.
fn max<T: ordered>(xs: [T]) -> T?
    effects none
    errors none
    native std_coll_max

# SFI-83, as for `sum`.
/// The numbers that `f` yields for the elements, added up as `sum` does.
fn sum_of<T, N: number>(xs: [T], f: (T) -> N) -> N
    effects none
    errors none
    native std_coll_sum_of

# SFI-170: which of several elements with the same key it is. §26.2 does not
# say, here and for `max_by`; it is the first.
/// The element for which `f` yields the least key, or `null` for an empty
/// list.
fn min_by<T, K: ordered>(xs: [T], f: (T) -> K) -> T?
    effects none
    errors none
    native std_coll_min_by

/// The element for which `f` yields the greatest key, or `null` for an empty
/// list.
fn max_by<T, K: ordered>(xs: [T], f: (T) -> K) -> T?
    effects none
    errors none
    native std_coll_max_by

/// The elements from least to greatest, in the order of §6.3. Equal ones stay
/// in the order they had.
fn sorted<T: ordered>(xs: [T]) -> [T]
    effects none
    errors none
    native std_coll_sorted

# SFI-61: equal keys keep their order in either direction.
/// The elements sorted by the key that `f` yields. Those with equal keys stay
/// in the order they had, also when `dir` is `.desc`.
fn sorted_by<T, K: ordered>(xs: [T], f: (T) -> K, dir: Sort = .asc) -> [T]
    effects none
    errors none
    native std_coll_sorted_by

/// The elements from last to first.
fn reversed<T>(xs: [T]) -> [T]
    effects none
    errors none
    native std_coll_reversed

/// Each different element once, where it first stood.
fn unique<T: data>(xs: [T]) -> [T]
    effects none
    errors none
    native std_coll_unique

# SF-12: a negative `n`. SFI-132 has the interim for text, the fault `index`,
# and proposes the same here.
/// The first `n` elements, or all of them if there are fewer.
fn take<T>(xs: [T], n: int) -> [T]
    effects none
    errors none
    native std_coll_take

# SF-12: a negative `n`, as for `take` (SFI-132).
/// What is left without the first `n` elements; empty if there are fewer.
fn skip<T>(xs: [T], n: int) -> [T]
    effects none
    errors none
    native std_coll_skip

# SF-12: an `n` of zero or less.
/// The list cut into pieces of `n` elements. Only the last may be shorter.
fn chunks<T>(xs: [T], n: int) -> [[T]]
    effects none
    errors none
    native std_coll_chunks

/// The elements gathered by the key that `f` yields, each group in the order
/// of the list.
fn group_by<T, K: ordered>(xs: [T], f: (T) -> K) -> map<K, [T]>
    effects none
    errors none
    native std_coll_group_by

/// The elements by the key that `f` yields. The last one with a key wins.
fn index_by<T, K: ordered>(xs: [T], f: (T) -> K) -> map<K, T>
    effects none
    errors none
    native std_coll_index_by

/// Pairs of the elements at the same position. What the longer list has more
/// is left out.
fn zip<T, U>(xs: [T], ys: [U]) -> [{ left: T, right: U }]
    effects none
    errors none
    native std_coll_zip

/// The texts one after another, with `sep` between them.
fn join(xs: [str], sep: str) -> str
    effects none
    errors none
    native std_coll_join

# SFI-68: it waits for the tasks it starts. SF-12: a `limit` of zero or less.
# The name `body` is not in §26.2.
/// What `body` yields for each element, in the order of the list. Up to
/// `limit` calls run at once, each under the rules of a branch of `parallel`
/// (§11.6); the first to fail stops the others.
fn parallel_map<T, U>(xs: [T], limit: int = 8, body: (T) -> U) -> [U]
    effects none
    errors none
    marks waits
    native std_coll_parallel_map

# --- Maps ---

/// The number of entries.
fn len<K: ordered, V>(m: map<K, V>) -> int
    effects none
    errors none
    native std_coll_len_map

/// Whether the map has no entry.
fn is_empty<K: ordered, V>(m: map<K, V>) -> bool
    effects none
    errors none
    native std_coll_is_empty_map

/// Whether the map has an entry for `k`.
fn has<K: ordered, V>(m: map<K, V>, k: K) -> bool
    effects none
    errors none
    native std_coll_has

/// The keys, from least to greatest.
fn keys<K: ordered, V>(m: map<K, V>) -> [K]
    effects none
    errors none
    native std_coll_keys

/// The values, in the order of their keys.
fn values<K: ordered, V>(m: map<K, V>) -> [V]
    effects none
    errors none
    native std_coll_values

/// The entries as records, in the order of their keys.
fn entries<K: ordered, V>(m: map<K, V>) -> [{ key: K, value: V }]
    effects none
    errors none
    native std_coll_entries

/// The value for `k`, or `default` if the map has none.
fn get<K: ordered, V>(m: map<K, V>, k: K, default: V) -> V
    effects none
    errors none
    native std_coll_get

/// A copy in which `k` has the value `v`, whether or not it had one.
fn with<K: ordered, V>(m: map<K, V>, k: K, v: V) -> map<K, V>
    effects none
    errors none
    native std_coll_with

/// A copy that has no entry for `k`.
fn without<K: ordered, V>(m: map<K, V>, k: K) -> map<K, V>
    effects none
    errors none
    native std_coll_without

/// The entries of both maps. For a key they share, the value is that of
/// `other`.
fn merged<K: ordered, V>(m: map<K, V>, other: map<K, V>) -> map<K, V>
    effects none
    errors none
    native std_coll_merged

# SFI-171: what `f` is given. §26.2 does not say. Here it gets the value alone,
# while the function of `filter` is shown with the key and the value.
/// A map with the same keys, and for each value what `f` yields for it.
fn map_values<K: ordered, V, U>(m: map<K, V>, f: (V) -> U) -> map<K, U>
    effects none
    errors none
    native std_coll_map_values

# §26.2 shows a lambda and no name for the parameter; `f` is that of the other
# rows.
/// The entries whose key and value `f` accepts.
fn filter<K: ordered, V>(m: map<K, V>, f: (K, V) -> bool) -> map<K, V>
    effects none
    errors none
    native std_coll_filter_map

# --- Updating methods: Annex B.1 ---
#
# Each stands on form 6 (SFI-64): the caller passes a place, and the native
# yields its new value beside the result.

/// Adds `x` at the end.
fn push<T>(var xs: [T], x: T) -> void
    effects none
    errors none
    native std_coll_push

/// Adds the elements of `ys` at the end.
fn extend<T>(var xs: [T], ys: [T]) -> void
    effects none
    errors none
    native std_coll_extend

/// Puts `x` at position `i` and moves what stood there and after it by one.
/// The length itself is a valid position; one outside is the fault `index`.
fn insert<T>(var xs: [T], i: int, x: T) -> void
    effects none
    errors none
    native std_coll_insert

/// Takes out the element at position `i` and yields it. A position that holds
/// none is the fault `index`.
fn remove_at<T>(var xs: [T], i: int) -> T
    effects none
    errors none
    native std_coll_remove_at

# SFI-51: where the elements are nullable, the result does not tell an empty
# list from a last element that is `null`.
/// Takes out the last element and yields it, or yields `null` if there is
/// none.
fn pop<T>(var xs: [T]) -> T?
    effects none
    errors none
    native std_coll_pop

/// Takes out every element.
fn clear<T>(var xs: [T]) -> void
    effects none
    errors none
    native std_coll_clear_list

/// Sorts in place, as `sorted` orders.
fn sort<T: ordered>(var xs: [T]) -> void
    effects none
    errors none
    native std_coll_sort

# SFI-61: `dir` has no default here, unlike that of `sorted_by`.
/// Sorts in place by the key that `f` yields, as `sorted_by` orders.
fn sort_by<T, K: ordered>(var xs: [T], f: (T) -> K, dir: Sort) -> void
    effects none
    errors none
    native std_coll_sort_by

/// Turns the order around in place.
fn reverse<T>(var xs: [T]) -> void
    effects none
    errors none
    native std_coll_reverse

# SFI-61: `null` where the map has no such key.
/// Takes out the entry for `k` and yields its value, or `null` if there is
/// none.
fn remove<K: ordered, V>(var m: map<K, V>, k: K) -> V?
    effects none
    errors none
    native std_coll_remove

/// Takes out every entry.
fn clear<K: ordered, V>(var m: map<K, V>) -> void
    effects none
    errors none
    native std_coll_clear_map
