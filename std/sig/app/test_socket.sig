prelude test_socket

# The client's end of a socket in a test (§29.6(4)). T-TL-09 binds it.

# A handle: it is one end of an open connection, and nothing compares, encodes,
# stores or keys it (SFI-76).
/// A connection that a test opened, or tried to.
type TestSocket
    kind handle
    native std_test_socket_test_socket

/// 101 if the route took the connection. Otherwise the status with which it
/// refused.
fn status(s: TestSocket) -> int
    effects none
    errors none
    marks member test
    native std_test_socket_status

# SFI-68: it runs the message's turn.
# SFI-188: §29.6(4) gives the message no type. A TestSocket does not say what
# the route receives, so whatever JSON can hold passes here, and one that does
# not fit ends the connection as it would for a real client. `bytes` go as a
# binary message, everything else as JSON text (§16.4(10)).
# SF-12: a connection that is closed or was refused.
/// Plays a client that sends a message, and returns when the route has dealt
/// with it.
fn send<T: encodable>(s: TestSocket, message: T) -> void
    effects none
    errors none
    marks test waits
    native std_test_socket_send

# SFI-68: messages may still be on their way through a task of the route. SF-12:
# a message that is not JSON, from a route that sends `bytes` (§16.4(10)).
/// All that the client has been sent since the connection opened, oldest first.
/// It takes nothing away: a second call has the same messages again.
fn received(s: TestSocket) -> [json]
    effects none
    errors none
    marks test waits
    native std_test_socket_received

# SFI-68: it runs what the route does after its last message.
/// Plays a client that leaves, and returns when the route has finished.
fn close(s: TestSocket) -> void
    effects none
    errors none
    marks test waits
    native std_test_socket_close
