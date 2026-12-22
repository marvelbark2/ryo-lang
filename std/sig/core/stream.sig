prelude stream

# Streams that a program produces (§16.2). T-RT-10 binds them. `send` of a Sink
# and the functions of a stream are the application library's (`streams.sig`).

# §6.1 names it among the handles.
/// The end of a stream at which its producer puts the items in.
type Sink<T>
    kind handle
    native std_stream_sink

# §26.8 writes the block without a name; `body` is the manifest's. Its errors
# reach the reader and are counted at this call all the same (SFI-72). What a
# producer may do is a rule of the checker (SFI-79). SFI-84: the name is also
# the word of a type.
# SFI-169: which types an item may have. §16.2 sets no limit, so `T` has no
# bound.
/// A stream of the values that the block sends. The block starts when the
/// stream is first read, as a task of its own, and goes no faster than the
/// reader.
fn stream<T>(t: type<T>, body: (Sink<T>) -> void) -> stream<T>
    effects none
    errors none
    native std_stream_stream
