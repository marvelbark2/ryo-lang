module std.http

# Requests to an address that is known only when the program runs (§26.11,
# §23.6). T-OT-02 binds them.

# SFI-68: it waits for the answer. SF-12: a `mailto` or `tel` address; a header
# that no request can have; a `timeout` of zero or less; an answer past the size
# limit (SFI-142).
/// Fetches what is at `url`. A status such as 404 is an answer and not an
/// error. Throws Timeout if there is no answer in time and Upstream if the
/// connection fails. An address on this machine or in a private network throws
/// Forbidden, since it may come from a user; `allow_private` lets it pass.
fn get(url: Url, headers: map<str, str> = [:], timeout: duration = 10s, allow_private: bool = false) -> HttpResponse
    effects net.read
    errors Forbidden, Timeout, Upstream
    marks waits
    native std_http_get

# SFI-68: it waits for the answer. SF-12: as for `get`, and a `method` that is
# no name of a method.
/// Sends `body` to `url` by a method of your choice. All else is as for `get`,
/// except that it counts as a change elsewhere, whatever the method: a
/// transaction may not hold it.
fn send(method: str, url: Url, body: bytes? = null, headers: map<str, str> = [:], timeout: duration = 10s, allow_private: bool = false) -> HttpResponse
    effects net.write
    errors Forbidden, Timeout, Upstream
    marks waits
    native std_http_send
