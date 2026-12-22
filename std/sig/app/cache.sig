module std.cache

# How long a response may be kept (§13.7). T-WR-03 binds them.

# SF-12: a negative `max_age` or `stale`.
# SFI-177: what becomes of a part of a second, which the header cannot say. It
# is dropped.
/// Everyone may keep the response for `max_age`, caches between the server and
/// the browser included. For `stale` after that they may still use it while
/// they fetch a new one. Only a route with `public: true` may say this.
fn public(max_age: duration, stale: duration = 0s) -> CachePolicy
    effects none
    errors none
    native std_cache_public

# SF-12: a negative `max_age`.
# SFI-177: a part of a second, as for `public`.
/// The browser that asked may keep the response for `max_age`, and nobody else
/// may.
fn private(max_age: duration) -> CachePolicy
    effects none
    errors none
    native std_cache_private
