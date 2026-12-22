prelude client_auth

# What a client's option `auth` may be (§23.2(2)). T-OT-01 binds them.

# SF-12: a token with a character that no header can hold. An overload of the
# `bearer` that reads a request (`web_request.sig`).
/// Shows the service a token, in the header `Authorization`.
fn bearer(token: secret) -> Auth
    effects none
    errors none
    native std_client_auth_bearer

# SF-12: a `user` with a colon, which would end the name too early.
/// Shows the service a name and a password, in the header `Authorization`.
fn basic(user: str, password: secret) -> Auth
    effects none
    errors none
    native std_client_auth_basic

# SF-12: a `header` that is no name of a header; a key with a character that no
# header can hold.
/// Shows the service a key, in a header that the service has a name for, such
/// as `x-api-key`.
fn api_key(header: str, value: secret) -> Auth
    effects none
    errors none
    native std_client_auth_api_key
