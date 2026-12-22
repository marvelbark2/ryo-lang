module std.db

# A second database (§20.6). T-DA-08 binds it. The statements that run there are
# built into the checker (SFI-69).

# SFI-68: it may connect at this call, so it has `waits`.
# SF-12: a `url` that is malformed; a database that cannot be reached.
/// Connects to a database that is not the application's own, for a `let` at the
/// top of a file. Only `sql` reaches it, by `on:`. No transaction covers what is
/// done there, and no policy.
fn open(url: secret, engine: Engine) -> Database
    effects none
    errors none
    marks toplevel waits
    native std_db_open
