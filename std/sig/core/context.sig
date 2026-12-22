prelude context

# Contexts set by hand (§26.8, §12.7). T-WR-02 binds it.

# §26.8 writes the block without a name; `body` is the manifest's. The rules
# for what may be set are the checker's (SFI-79).
/// For the length of a block, each context given by name has this value. Any
/// other is worked out anew there, even one that the caller has read already.
/// The result is the block's. `req` is not allowed (§12.7).
fn with_context<T>(...context, body: () -> T) -> T
    effects none
    errors none
    native std_context_with_context
