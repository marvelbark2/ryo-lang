prelude web_request

# What a program reads of `req`, the request it answers (§12.7(4), §26.9).
# T-WR-02 binds it.
#
# The receiver is called `r` here: `req` is a fixed name (§4.7), which a
# parameter may not have.

# SFI-186: whether a form that asks for another verb by `_method` (§15.6) shows
# that verb. §12.7 says as received, so it does not.
/// The verb the client sent, such as `GET`.
fn method(r: Request) -> str
    effects none
    errors none
    marks member
    native std_web_request_method

# SFI-186: whether the path still has its percent escapes. §12.7 says as
# received, so it does, unlike the parameters that a route takes from it.
/// The path the client asked for. The query is not part of it.
fn path(r: Request) -> str
    effects none
    errors none
    marks member
    native std_web_request_path

/// The host the client asked for. It may carry a port.
fn host(r: Request) -> str
    effects none
    errors none
    marks member
    native std_web_request_host

/// `http` or `https`, whichever the client used, even if a trusted proxy speaks
/// the other one to this process (§25.2).
fn scheme(r: Request) -> str
    effects none
    errors none
    marks member
    native std_web_request_scheme

/// Where the request comes from. Behind a trusted proxy that is the address the
/// proxy reports, not its own (§25.2).
fn ip(r: Request) -> str
    effects none
    errors none
    marks member
    native std_web_request_ip

/// A name that no other request has. The client sees it too, as
/// `x-ryo-request-id`, so it helps to find a report in the log.
fn id(r: Request) -> str
    effects none
    errors none
    marks member
    native std_web_request_id

# SF-12: a value that is not UTF-8 (SFI-176). HTTP lets one hold other bytes,
# and §12.7 does not say what the text is then.
/// What the request says under a header's name, in upper or lower case. Of
/// several values it is the first, and `null` if there is none.
fn header(r: Request, name: str) -> str?
    effects none
    errors none
    native std_web_request_header

# SF-12: a value that is not UTF-8, as for `header`.
/// Every value under a header's name. The list is empty if the client sent
/// none.
fn headers(r: Request, name: str) -> [str]
    effects none
    errors none
    native std_web_request_headers

# SFI-186: whether it undoes the encoding of `cookies.set`, as `cookies.get`
# does (§13.3(2)). §12.7 does not say. It does.
# SF-12: a value that then is not UTF-8 (SFI-176).
/// What the client holds for a cookie, or `null`.
fn cookie(r: Request, name: str) -> str?
    effects none
    errors none
    native std_web_request_cookie

# SFI-84: the name is also the word of a type.
# SF-12: a value whose percent escapes give no UTF-8 (SFI-176). §15.4 refuses
# the request for it only where the query fills parameters; this reads any key,
# and middleware may call it sooner.
/// What stands under a key of the query string, as plain text. Of several
/// values it is the first, and `null` if the key is missing.
fn query(r: Request, name: str) -> str?
    effects none
    errors none
    native std_web_request_query

# SFI-68: it can wait. Middleware may ask before the inputs are read (§12.5),
# when the rest of the body may still be on its way.
# SF-12: what goes wrong while the body is read here: it proves larger than
# `max_body`, its framing is broken, the client stops before the end, or nothing
# more of it comes in time.
/// All the bytes the client sent, as for checking a signature over them. It is
/// the fault `internal` where the route reads the body as a stream.
fn body(r: Request) -> bytes
    effects none
    errors none
    marks waits
    native std_web_request_body

# An overload of the `bearer` that signs calls to other services
# (`client_auth.sig`). SF-12: a token that is not UTF-8 (SFI-176).
/// The token with which a program, rather than a browser, says who it is. It
/// comes from the header `Authorization`; `null` without one.
fn bearer(r: Request) -> secret?
    effects none
    errors none
    native std_web_request_bearer
