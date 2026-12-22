prelude web_limits

# How often a client may call (§12.14, §26.9). T-WR-05 binds it.

# SF-12: an `n` or a `per` of zero or less. `rate` keeps `key` and never calls
# it; admission does, once the guards have passed. So what `key` throws or
# waits for is not counted at this call. What it reads is (§10.5).
/// A limit of `n` requests for every `per` that goes by, over all instances
/// together. `key` says whom a request is counted for, such as a user; without
/// it, that is the client's address.
fn rate(n: int, per: duration, key: (() -> str)? = null) -> Rate
    effects none
    errors none
    native std_web_limits_rate
