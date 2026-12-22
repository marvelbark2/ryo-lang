//! How a client's departure becomes the cancellation of the turn that serves
//! it (§11.5(1)): what raises the signal, on which protocol, and what does
//! not.
//!
//! This crate knows no turn. For each exchange a driver holds
//! [`api::Signals`] and the handler their [`api::Events`]; when the client
//! goes, the driver closes the signals, and the web runtime delivers that to
//! the turn as a cancellation at its next suspension point (§11.5(2)). The
//! events are a flag that can be read without polling, and a future to wait
//! on beside whatever else the turn waits on. An open WebSocket has events of
//! its own, [`ws::Socket::events`], which [`ws`] raises from the exchange's
//! and from what it reads.
//!
//! **There is no code here, because none is missing.** The watcher of 0.1, a
//! task beside each handler that peeked at the socket, is part of the drivers
//! now: `h1` reads ahead while an exchange runs, and `h2` is told by its
//! frames. A second watcher here would be a third reader of one socket.
//! `tests/disconnect_drivers.rs` holds each row below to it, on real sockets.
//!
//! # What is seen
//!
//! At once, without the handler's help:
//!
//! | The handler | The client closes, or its connection is reset | The client resets the stream (HTTP/2) |
//! |---|---|---|
//! | waits on something else | Yes; over HTTP/1.1 while at most 8 KiB of input wait unread | Yes |
//! | reads the request's body | Yes; the body fails too | Yes; the body fails too |
//! | streams its response | Yes; the stream is dropped | Yes; the stream is dropped |
//! | refuses the request | Yes, however much is unread | Yes |
//! | holds an open socket | Yes, while the socket is read; else by a ping (below) | Yes, while the socket is read; else by a ping (below) |
//!
//! Over HTTP/1.1 the end of the client's byte stream counts as its
//! departure, though it may have shut only its sending side (see `h1`,
//! section Events).
//!
//! # What is not
//!
//! - **HTTP/1.1, with more than 8 KiB of input unread.** The end of the
//!   stream lies behind bytes that nobody reads. It is seen when the handler
//!   reads that far, or when a write fails.
//! - **An open socket whose reading has stopped**, because its handler has
//!   [`ws::UNREAD_MAX`] of messages to take. Over HTTP/1.1 it is the case
//!   above. Over HTTP/2 the loss of the connection is seen all the same, but
//!   the reset of the socket's stream only when something is read or written:
//!   the driver asks an accepted stream for its state at no other time. Both
//!   are seen when the handler has taken what the client sent before, or sends
//!   something itself, and without the handler's help when a ping of the
//!   socket's cannot be written. One goes out for every 30 seconds in which
//!   nothing is read; the first after a client has closed its HTTP/1.1
//!   connection may still be taken by the kernel, so this can last a minute.
//! - **A client that vanishes without a word**: a machine that loses its
//!   power or its network. Over HTTP/2 the driver's own pings find out
//!   (`ping_interval`, `ping_timeout`); so do those of an open socket, over
//!   either protocol, within a minute (§16.4(12)). While the reading of the
//!   socket has stopped, no answer can be expected: over HTTP/1.1 it is then
//!   the kernel that gives the connection up, on Linux about a quarter of an
//!   hour after the first ping it could not deliver. Over HTTP/1.1 a request in
//!   progress has nothing of the kind; its response fails when the client
//!   does not take it (`send_timeout`), and a turn that writes nothing ends
//!   by its own deadline (§12.8).
//!
//! # From a socket's events to a cancellation
//!
//! | What happened | The socket's events | For the web runtime |
//! |---|---|---|
//! | The client left, with a Close or without; it did not answer a ping | Closed | Cancel a turn that is busy elsewhere than in its message loop |
//! | The client broke a rule, or takes no more messages | Closed | The same: the connection is over |
//! | [`ws::Socket::close`] | Not closed | The program closed it and goes on |
//! | The server shuts down | Not closed; the deadline is passed on | Leave the turn alone until the deadline (§11.8(2)), then cancel it |
//!
//! The flag stays up once raised, and the closing turn (§16.4(9)) begins
//! after the connection has ended, most often because the client left. It
//! must therefore not be bound to these events: they say that the client is
//! gone, not that this turn should stop. [`ws::Socket::end`] tells a turn
//! that begins how the connection ended.
//!
//! # Rejected
//!
//! - **A type of this module's between [`api::Events`] and the turn**: it
//!   would rename a flag. The web runtime knows which turn runs, and what a
//!   signal is.
//! - **Raising the events for the server's own close**: the body goes on
//!   after `conn.close()`, and a turn that closes and then saves would be
//!   rolled back by its own hand.
//!
//! [`api::Signals`]: crate::api::Signals
//! [`api::Events`]: crate::api::Events
//! [`ws`]: crate::ws
//! [`ws::Socket::events`]: crate::ws::Socket::events
//! [`ws::Socket::close`]: crate::ws::Socket::close
//! [`ws::Socket::end`]: crate::ws::Socket::end
//! [`ws::UNREAD_MAX`]: crate::ws::UNREAD_MAX
