module std.cors

# Which other origins may call a route (§26.9, §12.13). T-WR-02 binds them.

# SF-12: an origin, method or header name that is not well formed; a negative
# `max_age`.
/// Admits pages of the listed origins, for these methods and request headers.
/// With `credentials` a browser may send its cookies along. `max_age` is how
/// long it may remember the answer to its preflight request.
fn allow(origins: [str], methods: [str] = ["GET", "POST", "PUT", "PATCH", "DELETE"], headers: [str] = ["content-type"], credentials: bool = false, max_age: duration = 10m) -> Cors
    effects none
    errors none
    native std_cors_allow

/// Admits pages of any origin. A browser never sends its cookies along.
fn any() -> Cors
    effects none
    errors none
    native std_cors_any
