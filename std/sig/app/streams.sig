prelude streams

# Working with a stream, and feeding one (§26.11, §16.1, §16.2). T-RT-10 binds
# them. `stream(T)`, which makes one, is in `core/stream.sig`.
#
# A stream has one reader. After any function here but `send`, the stream it was
# given belongs to the result.
#
# SF-12, for those same functions: a stream that was read or passed on before.
# §16.1 names no failure for a second reader.

# What `f` throws ends the new stream, and is counted at this call (SFI-72).
/// A stream of what `f` makes of each item. Nothing is read before somebody
/// reads the result.
fn map<T, U>(s: stream<T>, f: (T) -> U) -> stream<U>
    effects none
    errors none
    native std_streams_map

# What `f` throws, as for `map`.
/// A stream of only those items for which `f` says `true`.
fn filter<T>(s: stream<T>, f: (T) -> bool) -> stream<T>
    effects none
    errors none
    native std_streams_filter

# SF-12: a negative `n`.
/// A stream that ends after `n` items, or before if there are fewer. Whatever
/// produced the rest is stopped.
fn take<T>(s: stream<T>, n: int) -> stream<T>
    effects none
    errors none
    native std_streams_take

/// One stream out of two. Whichever has an item ready goes first, so their
/// items mix in no fixed order.
fn merge<T>(a: stream<T>, b: stream<T>) -> stream<T>
    effects none
    errors none
    native std_streams_merge

# SFI-68: it reads the stream. SFI-72: the error a stream ends with is thrown
# here, but it was counted where the stream was made. SF-12: a list past the
# size limit (SFI-142).
/// Reads to the end and yields the items as a list. On a stream that never
/// ends, neither does this. If the stream fails, so does the call.
fn collect<T>(s: stream<T>) -> [T]
    effects none
    errors none
    marks waits
    native std_streams_collect

# SFI-68: a suspension point (§16.2(3)). SF-12: a call when the block that the
# sink was made for has ended.
/// Passes one item to whoever reads the stream. It holds the producer back
/// until the reader wants more.
fn send<T>(out: Sink<T>, x: T) -> void
    effects none
    errors none
    marks waits
    native std_streams_send
