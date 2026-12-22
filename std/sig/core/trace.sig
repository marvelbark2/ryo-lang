prelude trace

# Spans (§26.8). T-OT-03 binds it.

# §26.8 writes the block without a name; `body` is the manifest's.
/// Times a block: the trace of the running turn gets a span of this name for
/// it. The block's value is passed on.
fn trace<T>(name: str, body: () -> T) -> T
    effects none
    errors none
    native std_trace_trace
