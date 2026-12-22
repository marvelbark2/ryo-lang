module std.cookies

# Cookies of the request and the response (§13.3). T-WR-03 binds them.

# SF-12: a call where there is no request, as in a job (§13.3(6) covers only
# setting one); a value whose percent escapes give no UTF-8 (SFI-176).
/// What the browser holds for a cookie, as `set` was given it. `null` if it
/// sent none.
fn get(name: str) -> str?
    effects none
    errors none
    native std_cookies_get

# SFI-73: §13.3(2) writes no type for `name` and `value`; both are `str`, as at
# `get`.
# SF-12: a `name` or a `path` that no cookie can have; a negative `max_age`.
/// Has the browser keep a cookie: for `max_age`, or until it is closed. A turn
/// that fails sets none. Where there is no request to answer, it is the fault
/// `internal`.
fn set(name: str, value: str, max_age: duration? = null, path: str = "/", http_only: bool = true, secure: bool = true, same_site: SameSite = .lax) -> void
    effects none
    errors none
    native std_cookies_set

# SF-12: a call where there is no request; a `name` or a `path` that no cookie
# can have.
# SFI-73: §13.3(3) writes no type for `name`; it is `str`, as at `get`.
/// Has the browser forget a cookie. `path` must be the one it was set with.
fn clear(name: str, path: str = "/") -> void
    effects none
    errors none
    native std_cookies_clear
