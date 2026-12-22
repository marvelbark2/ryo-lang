prelude identity

# Passwords and signing in (§26.10). T-DR-07 binds them: those of Password in
# `ryo-std`, those of Sessions in `ryo-web`.
#
# The functions of Sessions act as inside `sudo` (§26.10(5)).

# SFI-68: slow on purpose, so it is done off the task's thread. SF-12: the
# memory it needs cannot be had.
# SFI-71: whether it has the effect `time`, since the salt is a random value.
# §26.10 states no effect and no row of §10.2 names the function, so it has
# none.
/// Turns a password into what a table may keep in its place. The same password
/// gives another hash each time, so compare with `verify` and not with `==`.
fn Password.hash(s: secret) -> Password
    effects none
    errors none
    marks waits
    native std_identity_password_hash

# SFI-68: as slow as `Password.hash`. SF-12: the memory it needs cannot be had;
# a stored hash that is damaged.
/// Whether `s` is the password behind this hash. How long the answer takes does
/// not give away how close a guess was.
fn verify(p: Password, s: secret) -> bool
    effects none
    errors none
    marks waits
    native std_identity_verify

# SFI-68: it sends statements of its own. The one that notes the use stands
# outside the turn's transaction (§26.10(4)), so it is no `db.write` and a safe
# route may call this. SF-12: the database fails; a call where there is no
# request, as in a job.
/// Who is signed in, or `null` if nobody is. Asking keeps the session alive.
fn current<U>(sessions: Sessions<U>) -> U?
    effects db.read
    errors none
    marks waits
    native std_identity_current

# SFI-68: it sends statements of its own. SF-12: the database fails; a call
# outside a request turn, as in a job, a socket or an `after_response` block.
# SFI-71: whether it also has `time`, since the token is a random value. §26.10
# and §10.2 both give it `db.write` alone.
/// Signs a user in, by a cookie that goes out with the response. Check the
/// password first: this does not. A session that the request came with is over,
/// and with `single` so are all others of this user.
fn login<U>(sessions: Sessions<U>, user: U) -> void
    effects db.write
    errors none
    marks waits
    native std_identity_login

# SFI-68: it sends a statement of its own. SF-12: the database fails; a call
# outside a request turn, as for `login`.
/// Signs the caller out, in this browser only. Sockets and streams that the
/// session opened close within seconds.
fn logout<U>(sessions: Sessions<U>) -> void
    effects db.write
    errors none
    marks waits
    native std_identity_logout

# SFI-68: it sends a statement of its own. SF-12: the database fails.
/// Signs a user out on every device, as after a change of password.
fn logout_all<U>(sessions: Sessions<U>, user: U) -> void
    effects db.write
    errors none
    marks waits
    native std_identity_logout_all
