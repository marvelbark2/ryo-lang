prelude sockets

# The server's end of a socket (§16.4, §16.5). T-ST-02 binds them.
#
# The first call of any of them accepts the connection (§16.4(2)). Before it, an
# error is still an ordinary answer to the request.

# SFI-68: it waits for messages. SFI-72: what the block throws closes the
# connection and ends the route's body, so it is not counted here (§16.5(1)).
# SF-12: a call from inside the block of `each` or `fold`. §16.4 writes the
# block without a name; `body` is the manifest's.
/// Has the block answer the client, message by message, for as long as the
/// connection lasts. The guards run again for each, so a right that was taken
/// away is gone at once. Every message is a transaction of its own; the one
/// before the call is committed.
fn each<In, Out>(conn: Socket<In, Out>, body: (In) -> void) -> void
    effects none
    errors none
    marks waits
    native std_sockets_each

# SFI-68, SFI-72 and SF-12: as for `each`.
/// As `each`, for a route that has to remember something from one message to the
/// next: the block takes what it yielded last time, at first `initial`. The
/// call yields what the last message left.
fn fold<In, Out, S>(conn: Socket<In, Out>, initial: S, body: (S, In) -> S) -> S
    effects none
    errors none
    marks waits
    native std_sockets_fold

# SFI-68: it waits for the connection to close. SF-12: a call from inside the
# block of `each` or `fold`.
/// Holds the route open until the client has gone, for a route that only sends.
/// What the client says meanwhile is thrown away.
fn wait<In, Out>(conn: Socket<In, Out>) -> void
    effects none
    errors none
    marks waits
    native std_sockets_wait

# SFI-68: it writes to the connection. SF-12: a `code` that no program may send;
# a `reason` too long for its frame.
/// Hangs up. `code` and `reason` tell the client why.
fn close<In, Out>(conn: Socket<In, Out>, code: int = 1000, reason: str = "") -> void
    effects none
    errors none
    marks waits
    native std_sockets_close

# SFI-68: it writes to the connection. SF-12: the connection is closed.
/// Sends the client a message; if a transaction is open, not before it has
/// committed. A client that is too slow to read loses the connection.
fn send<In, Out>(conn: Socket<In, Out>, x: Out) -> void
    effects none
    errors none
    marks waits
    native std_sockets_send

# SFI-68: it writes to the connection. SF-12: the connection is closed; an `s`
# that was read or passed on before.
/// Keeps the client supplied from a stream, such as a topic's, while the route
/// goes on with something else. An open transaction has to commit first.
fn forward<In, Out>(conn: Socket<In, Out>, s: stream<Out>) -> void
    effects none
    errors none
    marks waits
    native std_sockets_forward
