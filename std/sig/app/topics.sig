prelude topics

# Messages to whoever is listening now (§16.6). T-ST-03 binds them.

# §16.6 calls the parameters `T` and `K`; a parameter's name begins with a small
# letter. What `K` may be is T-SE-05's check (SFI-79).
/// A channel for messages of type `t`, for a `let` at the top of a file. Each
/// value of `key`, such as a room, has its own listeners.
fn topic<T: encodable, K>(t: type<T>, key: type<K>) -> Topic<T, K>
    effects none
    errors none
    marks toplevel
    native std_topics_topic

/// As `topic`, without keys: whoever listens gets every message.
fn broadcast<T: encodable>(t: type<T>) -> Broadcast<T>
    effects none
    errors none
    marks toplevel
    native std_topics_broadcast

# SFI-68: where no transaction is open it sends at once.
/// Tells whoever is listening under `key` just now, on any instance. Who comes
/// later never learns of it. If a transaction is open, it has to commit first.
fn publish<T, K>(t: Topic<T, K>, key: K, message: T) -> void
    effects publish
    errors none
    marks waits
    native std_topics_publish_topic

# SFI-68: as for a topic.
/// Tells whoever is listening just now. All else is as for a topic.
fn publish<T>(b: Broadcast<T>, message: T) -> void
    effects publish
    errors none
    marks waits
    native std_topics_publish_broadcast

# The stream ends with Overflow and the call never throws it. It is listed here
# because the errors of a stream are counted where the stream is made (SFI-72).
/// Listens under `key` from now on; what was sent before is not to be had. A
/// reader who falls too far behind loses the stream, which ends with Overflow.
fn subscribe<T, K>(t: Topic<T, K>, key: K) -> stream<T>
    effects none
    errors Overflow
    native std_topics_subscribe_topic

# Overflow, as for a topic.
/// Listens to every message from now on. All else is as for a topic.
fn subscribe<T>(b: Broadcast<T>) -> stream<T>
    effects none
    errors Overflow
    native std_topics_subscribe_broadcast
