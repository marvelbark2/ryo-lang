# A sample module for the round-trip test of the manifest format
# (std/sig/README.md). Its entries are invented; they are not the
# library's manifest: the entries under std/sig/ are.

module std.http

# Invented requests.
fn fetch(target: Url, tags: map<str, str> = [:], retries: int = 2) -> Parcel
    effects net.read
    errors Lost, Slow, Upstream
    native std_http_fetch

fn post_card(target: Url, payload: [Parcel], stamp: str? = null) -> Parcel
    effects net.write
    errors Lost, Slow, Upstream
    native std_http_post_card
fn ping(target: Url) -> bool
    effects net.read
    errors Slow
    native std_http_ping


# A comment after the last entry, and a blank line after it.

