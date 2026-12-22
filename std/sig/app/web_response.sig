prelude web_response

# Building a response (§13.2), addresses (§13.5), and the functions of §26.9
# that go with them. T-WR-03 binds them, except the two that take a stream,
# which are T-ST-01's (D-53(11)).
#
# A status below 200 or above 599 is a fault in every function that takes one.
# §13.2 does not name the fault.

# `T` has no bound: the value may also be a stream, a query or a Response, and
# T-WB-03 converts it at the call by §13.1. So nothing is queried here and the
# call does not wait.
# SF-12: a `status` that allows no body (204, 205 or 304) with a value that has
# one; a fault for now (SFI-12).
/// Answers with a value, just as if the route had returned it, but under a
/// status of your choice from 200 to 599; any other is a fault.
fn respond<T>(value: T, status: int = 200) -> Response
    effects none
    errors none
    native std_web_response_respond

# `T` as for `respond`.
/// Answers 201 with what was made. `location` tells the client where to find it
/// from now on. A value that JSON cannot hold is the fault `encoding`.
fn created<T>(value: T, location: Path? = null) -> Response
    effects none
    errors none
    native std_web_response_created

/// Answers 204: all went well and there is nothing to show.
fn no_content() -> Response
    effects none
    errors none
    native std_web_response_no_content

# SF-12: a status that §13.2 lets pass and that is none of the five, such as
# 200.
/// Sends the browser on to another page of this application. With 303 it asks
/// for that page by GET, which suits a form that was accepted. The other
/// choices are 301, 302, 307 and 308; below 200 or above 599 it is a fault.
fn redirect(to: Path, status: int = 303) -> Response
    effects none
    errors none
    native std_web_response_redirect_path

# SF-12: a status that is no redirect. This row does not list the five.
/// Sends the browser on to an address anywhere. If the address came from a
/// user, so does the place where the browser ends up. `status` is as for a path.
fn redirect(to: Url, status: int = 303) -> Response
    effects none
    errors none
    native std_web_response_redirect_url

# SF-12: a `status` that allows no body, as for `respond`, with a `body` that is
# not empty.
/// Answers with plain text, not as JSON. `status` is as for `respond`.
fn text(body: str, status: int = 200) -> Response
    effects none
    errors none
    native std_web_response_text_str

# T-ST-01 binds it. SF-12: a `status` that allows no body, as for `respond`; a
# `source` that was read or passed on before.
/// Answers with plain text that is still being written. Each piece leaves as
/// soon as the stream yields it. `status` is as for `respond`.
fn text(source: stream<str>, status: int = 200) -> Response
    effects none
    errors none
    native std_web_response_text_stream

# SF-12: a `media` that is no media type.
/// Answers with bytes of the type `media`, such as `image/png`. With a
/// `filename` the browser offers to save them under that name. A control
/// character in either text is the fault `internal`.
fn binary(data: bytes, media: str, filename: str? = null) -> Response
    effects none
    errors none
    native std_web_response_binary

# T-ST-01 binds it. SF-12: a `media` that is no media type; a `source` that was
# read or passed on before.
/// As `binary`, for a file too large to hold or not finished yet: its pieces
/// leave as the stream yields them.
fn download(source: stream<bytes>, media: str, filename: str? = null) -> Response
    effects none
    errors none
    native std_web_response_download

# SF-12: a `code` that allows no body, as for `respond`, if `r` has one.
/// The response `r`, but under the status `code`, from 200 to 599. Any other is
/// a fault.
fn with_status(r: Response, code: int) -> Response
    effects none
    errors none
    native std_web_response_with_status

# SF-12: a name without control characters that is still no name of a header,
# such as one with a space or none at all; a value with a space or a tab at
# either end (SFI-9).
# SFI-11: the other headers of the connection itself, such as `keep-alive` and
# `upgrade`, are the same fault as the four named below.
/// The response `r` with one header more. One that would be there anyway, such
/// as `cache-control`, gives way to yours. But `set-cookie`, `connection`,
/// `content-length` and `transfer-encoding` are the fault `internal`, and so is
/// a control character in either text.
fn with_header(r: Response, name: str, value: str) -> Response
    effects none
    errors none
    native std_web_response_with_header

# SF-12: a `ttl` of zero or less.
# SFI-71: its result depends on the clock, but §26.9 states no effect, and for
# the clock §10.2 names only `now` and `today`. So it has none.
/// For a link in a mail: it carries the token that a route with a LinkToken
/// asks for. Any guard of the route still applies. The token is good for `ttl`,
/// and for `to` alone.
fn signed_link(to: Path, ttl: duration = 24h) -> Path
    effects none
    errors none
    native std_web_response_signed_link

/// The full address of a page of this application, for use outside it, as in a
/// mail. It starts with the origin that `ryo.toml` states (§25.2).
fn absolute(p: Path) -> Url
    effects none
    errors none
    native std_web_response_absolute

/// An Invalid with a single message, for a `throw`. `field` is the input to
/// show it at; without one it concerns the form as a whole.
fn invalid(message: str, field: str = "") -> Invalid
    effects none
    errors none
    native std_web_response_invalid

/// Makes a path of text that comes from outside. It is safe to redirect to the
/// result: text that a browser could take for another site throws Invalid, as
/// does any other text that is no path.
fn Path.parse(text: str) -> Path
    effects none
    errors Invalid
    native std_web_response_path_parse

/// Makes an address of text that comes from outside. Throws Invalid if the text
/// is no full address, or if a Url may not have its scheme. The address may
/// lead anywhere.
fn Url.parse(text: str) -> Url
    effects none
    errors Invalid
    native std_web_response_url_parse

/// The path `p` with one more name and value in its query, encoded as they need
/// to be.
fn with_query(p: Path, name: str, value: str) -> Path
    effects none
    errors none
    native std_web_response_with_query
