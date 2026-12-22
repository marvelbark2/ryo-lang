prelude socket_types

# Sockets (§16.4). T-ST-02 binds the type.

# §6.1 names it among the handles.
/// An open connection of a `ws` route, which receives values of `In` and sends
/// values of `Out`.
type Socket<In, Out>
    kind handle
    native std_socket_types_socket
