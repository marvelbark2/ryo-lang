prelude topic_types

# Messages to whoever listens (§16.6). T-ST-03 binds both.

# §6.1 names it among the handles.
/// A channel for messages of type `T`, one for each key of type `K`, which
/// reaches every instance of the application.
type Topic<T, K>
    kind handle
    native std_topic_types_topic

# A handle, as Topic is: §16.6(1) makes it one with a single key.
/// A topic without keys: one channel for all who listen.
type Broadcast<T>
    kind handle
    native std_topic_types_broadcast
