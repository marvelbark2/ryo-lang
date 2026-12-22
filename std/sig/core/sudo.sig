prelude sudo

# Work without policies (§26.8, §21.5). T-DA-06 binds it.

# §26.8 writes the block without a name; `body` is the manifest's.
/// Lets a block reach rows that a table's policies would keep from it, and
/// gives back its value. Only what goes to the database before the block ends
/// is free of them; a query, lambda or stream that it hands on is not (§21.5).
/// Tools list every use (§27.1).
fn sudo<T>(body: () -> T) -> T
    effects none
    errors none
    native std_sudo_sudo
