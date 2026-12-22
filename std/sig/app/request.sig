module std.request

# Requests that a test makes of the application (§29.6(4)). T-CF-04 binds them,
# except `connect`, which is T-TL-09's.
#
# `as` takes the row of a user. That its table is the one the application's
# Sessions are for is a pass of T-TL-07 (SFI-85). A parameter that is left out
# binds its type parameter by the default (SFI-80).

# SFI-68: it runs the turn of the request.
/// Asks for `path` by GET and yields the whole answer, an error status like any
/// other. `as` is the user who asks; without it nobody is signed in.
fn get<U: table>(path: Path, headers: map<str, str> = [:], as: U? = null) -> TestResponse
    effects none
    errors none
    marks test waits
    native std_request_get

# SFI-68: it runs the turn of the request.
# §29.6(4) writes no types for `body` and `form` and no place for `form`; those
# here are the manifest's. That a call does not give both is a pass of T-CF-04
# (SFI-79).
/// Sends something new. `body` goes out as JSON; `form` goes out the way a
/// browser sends a form, and takes its place. The rest is as for `get`.
fn post<B: encodable, F: record, U: table>(path: Path, body: B? = null, headers: map<str, str> = [:], as: U? = null, form: F? = null) -> TestResponse
    effects none
    errors none
    marks test waits
    native std_request_post

# SFI-68: it runs the turn of the request. Parameters as for `post`.
/// Sends a full replacement for something, with a `body` or a `form` as `post`
/// takes them.
fn put<B: encodable, F: record, U: table>(path: Path, body: B? = null, headers: map<str, str> = [:], as: U? = null, form: F? = null) -> TestResponse
    effects none
    errors none
    marks test waits
    native std_request_put

# SFI-68: it runs the turn of the request. Parameters as for `post`.
/// Sends a change to part of something, with a `body` or a `form` as `post`
/// takes them.
fn patch<B: encodable, F: record, U: table>(path: Path, body: B? = null, headers: map<str, str> = [:], as: U? = null, form: F? = null) -> TestResponse
    effects none
    errors none
    marks test waits
    native std_request_patch

# SFI-68: it runs the turn of the request. Parameters as for `post`.
/// Asks for something to be removed. Most routes want neither `body` nor `form`
/// here.
fn delete<B: encodable, F: record, U: table>(path: Path, body: B? = null, headers: map<str, str> = [:], as: U? = null, form: F? = null) -> TestResponse
    effects none
    errors none
    marks test waits
    native std_request_delete

# T-TL-09 binds it. SFI-68: it runs the opening turn.
/// Opens a socket route and gives the test the client's end. If the route
/// refuses, nothing is thrown: look at `status`.
fn connect<U: table>(path: Path, headers: map<str, str> = [:], as: U? = null) -> TestSocket
    effects none
    errors none
    marks test waits
    native std_request_connect
