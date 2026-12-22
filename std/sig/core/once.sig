prelude once

# Doing a thing once (§26.8, §19.8). T-DR-04 binds it.
#
# §26.8 writes the block without a name; `body` is the manifest's.

# SFI-71: it stores its key, so it has `db.write`, though neither §26.8 nor
# §10.2 says so. SFI-68: it sends a statement of its own.
# SF-12: the write of the key fails; a transaction that `once` began itself
# (§19.8) never gets through; a `ttl` of zero or less.
# SFI-166: whether the second of these is Unavailable, as §19.3(5) has it for
# `transaction`. §19.8 names no error, and §19.3(1) does not list `once` among
# the work that is run again.
/// Runs the block unless one with this key has run and committed within `ttl`,
/// and yields whether it ran. The key and what the block writes are stored
/// together or not at all.
fn once(key: str, ttl: duration = 30d, body: () -> void) -> bool
    effects db.write
    errors none
    marks waits
    native std_once_once
