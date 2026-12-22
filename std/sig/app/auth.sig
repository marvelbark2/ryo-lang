module std.auth

# Setting up sessions (§26.10). T-DR-07 binds it. What a program does with them
# is in `identity.sig`.

# §26.10 calls the first parameter `U`; a parameter's name begins with a small
# letter. SF-12: a `ttl` of zero or less; a `cookie` that is no name of a
# cookie.
/// Sessions for the users of one table, for a `let` at the top of a file. One
/// is over when `ttl` goes by and no request has asked `current()` for its
/// user. `single` allows each user one session at a time, and `cookie` names
/// the browser's cookie.
fn sessions<U: table>(u: type<U>, ttl: duration = 14d, single: bool = false, cookie: str = "session") -> Sessions<U>
    effects none
    errors none
    marks toplevel
    native std_auth_sessions
