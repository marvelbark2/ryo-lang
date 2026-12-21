# A sample module for the round-trip test of the manifest format
# (std/sig/README.md). It uses names of the library, but it is not the
# library's manifest: the entries under std/sig/ are.

module std.http

# Outbound requests.
fn get(url: Url, headers: map<str, str> = [:], timeout: duration = 10s, allow_private: bool = false) -> HttpResponse
    effects net.read
    errors Forbidden, Timeout, Upstream
    native std_http_get

fn send(method: str, url: Url, body: bytes? = null, headers: map<str, str> = [:], timeout: duration = 10s, allow_private: bool = false) -> HttpResponse
    effects net.write
    errors Forbidden, Timeout, Upstream
    native std_http_send
type HttpResponse = { status: int, headers: map<str, str>, body: bytes }
    native std_http_response


# A comment after the last entry, and a blank line after it.

