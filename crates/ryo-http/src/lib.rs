//! Listeners, TLS, HTTP/1.1 and HTTP/2, bodies, compression, WebSocket frames and assets. Knows no Ryo type (plan ch. 4.8).
//!
//! `unsafe` code is permitted in this crate (plan ch. 4.5); each block carries a `// SAFETY:` comment.
//!
//! # The transport interface ([`api`], T-HT-01)
//!
//! [`api`] is the boundary between the network and the web runtime, and a
//! frozen contract (plan ch. 7.2): changing it is a task of its own. Its
//! consumers are the transport lane, whose protocol drivers live in this
//! crate (`h1`, `h2` and `limits` of T-HT-03, `listen`, `tls` and `shutdown`
//! of T-HT-02, `body` and `compress` of T-HT-04, `files` of T-HT-05, `ws` and
//! `disconnect` of T-HT-06, `h3` of T-HT-07), and the web runtime
//! (`ryo-web`, from T-WR-01), which implements [`api::Handler`] once.
//!
//! ## The boundary
//!
//! A driver turns bytes from a connection into an [`api::Request`]: a
//! [`api::RequestHead`] borrowed from the driver's buffers, an owned
//! [`api::Body`] with a declared length and a pull interface, the
//! exchange's [`api::Events`] (closed; shutting down), and an
//! [`api::Upgrade`] when one is offered (the driver keeps the matching
//! [`api::UpgradeOffer`]). It awaits [`api::Handler::serve`] and
//! takes back `Option<`[`api::Response`]`>`: a head, then a body that is
//! contiguous bytes, a vector of slices, a file range, a pull stream, or an
//! accepted upgrade whose connection becomes a two-way byte stream
//! ([`api::Upgraded`]). `None` is a request not answered (§11.5(4)). A
//! request refused at step 1 of §12.5 goes to [`api::Handler::refuse`], with
//! whatever of the request was read and events of its own
//! ([`api::Refusal`]), so that even the 400
//! of a malformed request is rendered by the web runtime, page or problem
//! document and `error_page` included (§13.4, §13.6(4)). The proxy rules of
//! §25.2 run inside [`api::RequestHead::new`], so a head whose `req.ip`,
//! `req.host` and `req.scheme` were not resolved cannot exist; forwarding
//! headers that cannot be believed refuse the head. Per-connection limits
//! are [`api::ConnectionLimits`].
//!
//! No type of hyper, h2, rustls or tokio appears in a signature of the
//! transport interface ([`api`]): its only foreign type is [`bytes::Bytes`],
//! the buffer that hyper, h2 and the QUIC stacks already hand out, so that
//! chunks cross without a copy; the drivers and listeners on the transport's
//! side of the boundary take tokio byte streams.
//!
//! ## Who owns each buffer
//!
//! | Buffer | Owner | Until |
//! |---|---|---|
//! | Request head (method, target, fields) | The driver; the handler borrows it | `serve`'s (or `refuse`'s) future completes (after a close too: see obligation 6), which is before the response is written |
//! | A copy of the head ([`api::OwnedRequestHead`]) | Whoever made it | Dropped; two allocations, one copy |
//! | Request body chunks | Shared ([`bytes::Bytes`] over the driver's read buffers) | The last holder drops the chunk |
//! | Response head ([`api::HeaderList`]) | Moved from the handler to the driver | Written |
//! | Response body | Moved to the driver; constant parts shared with the program image | Written, or dropped unread for `HEAD` |
//! | Upgraded connection chunks | Shared, both ways | The last holder drops them |
//!
//! The walk-throughs of a 1 GiB upload and of a 10-byte JSON response, buffer
//! by buffer, are on the page of [`api`].
//!
//! ## What a driver must do
//!
//! The types enforce what they can; the rest falls to the protocol drivers
//! (T-HT-03, T-HT-07), which test each point:
//!
//! 1. Check the head against [`api::ConnectionLimits`] and build it with
//!    [`api::RequestHead::new`] (which applies the proxy rules, refuses a
//!    repeated `Host`, in HTTP/2 and HTTP/3 a `Host` that names another
//!    authority than `:authority`, and HTTP/3 on a connection whose scheme is
//!    `http`, [`api::HeadError::Version`]). The authority given is, in
//!    HTTP/1.1, the absolute-form target's when there is one (RFC 9112
//!    §3.2.2), else the one `Host`; an HTTP/1.1 request with no `Host` is
//!    malformed, even with an absolute-form target. Before building it,
//!    refuse a `CONNECT` that offers no upgrade (a tunnel) with
//!    [`api::RefusalCause::Unsupported`]. Offer an upgrade
//!    ([`api::HeadParts::with_upgrade`]) only on a `GET` in HTTP/1.1 or an
//!    extended `CONNECT` in HTTP/2 and HTTP/3: never on HTTP/1.0, whose
//!    `Upgrade` field a server ignores (RFC 9110 §7.8), nor on an HTTP/1.1
//!    request of another method, whose `Upgrade` field the driver ignores or
//!    whose handshake it refuses with 400 as RFC 6455 §4.2.1 allows. The
//!    constructor refuses a tunnel and a misplaced offer
//!    ([`api::HeadError::Upgrade`]) only as a safety net; the decision is
//!    the driver's. On any failure await [`api::Handler::refuse`] with
//!    the [`api::RefusalCause`], the events of a new exchange (obligation 6
//!    applies to it as to any other) and whatever was read
//!    ([`api::Refusal::with_request`], [`api::Refusal::with_headers`],
//!    [`api::Refusal::with_error`]); write what it returns by obligations 3,
//!    4, 7 and 8 (so a refused `HEAD` gets no body), and close an HTTP/1.1
//!    connection after it.
//! 2. Read the body only when [`api::Body`] is polled: send `100 Continue` on
//!    the first poll and never before, give back HTTP/2 and HTTP/3 flow-control
//!    window as chunks are taken, and after the response discard at most
//!    `unread_drain` unread bytes before closing an HTTP/1.1 connection.
//!    Answer the body's end only at its real end (the declared count in
//!    HTTP/1.1, the end of the stream in HTTP/2 and HTTP/3), so that `Body`
//!    reports bytes beyond a declared length; reset a stream whose DATA
//!    exceeds its `content-length` even when the handler stopped reading.
//! 3. Write the response head, then its body, deriving the framing itself:
//!    `content-length` from [`api::ResponseBody::len`], or chunked or DATA
//!    frames for a stream of unknown length. The fields a [`api::HeaderList`]
//!    refuses (`connection`, `content-length`, `transfer-encoding` and the
//!    others of [`api::HeaderName::is_transport_owned`]) are the driver's to
//!    write.
//! 4. For `HEAD`, write the head with the length the body would have had, when
//!    it is known, and drop the body unread. This holds for the answer to a
//!    refusal too, whenever the method token was read as `HEAD`; a driver
//!    that read the method offers it ([`api::Refusal::with_request`]). Only
//!    when the method was never read (over HTTP/1.1, a request line that is
//!    malformed, or that did not arrive whole within `head_bytes` and
//!    `head_timeout`) is a refusal's body written.
//! 5. For `None` from `serve` (not answered, §11.5(4)), write nothing: close an
//!    HTTP/1.1 connection, reset an HTTP/2 stream (`CANCEL`) or an HTTP/3
//!    stream (`H3_REQUEST_CANCELLED`).
//! 6. Close the exchange's [`api::Signals`] when the client goes away, signal
//!    shutdown with the end of the grace period, and drop `Signals` when the
//!    exchange ends. After a close, keep polling `serve` until it completes:
//!    the handler unwinds in place (§11.5(3): defers, rollback) while it
//!    still borrows the head, so it needs no copy of it. Abandon a future
//!    only when the process stops after the grace period. In HTTP/2 and
//!    HTTP/3, count the reset streams still unwinding on a connection
//!    against `pending_resets`. Count the upgraded streams that somebody
//!    still holds apart from those, open or left by the client, and close the
//!    connection the same way when they pass twice `streams`. All of this
//!    applies to `refuse` and the [`api::Refusal::events`] of a refused
//!    request, from the moment the refusal is handed over. For an accepted
//!    upgrade the exchange lasts until the upgraded stream is dropped: keep
//!    its `Signals`, and close and signal them, until then, so that shutdown
//!    (§11.8(3)) and the client's departure reach an open socket.
//! 7. Report delivery through [`api::SendNotice`] once the body is written or
//!    has failed; a stream that fails part-way ends the response abruptly
//!    (HTTP/1.1: close without the last chunk; HTTP/2: `RST_STREAM`), never
//!    as a complete one.
//! 8. For [`api::ResponseBody::Upgrade`], first check that it answers this
//!    exchange's offer ([`api::UpgradeOffer::answers`]); a response from
//!    `refuse`, and one to a request that offered nothing (`HEAD` never
//!    does), answers none. If it does not, write nothing, drop the
//!    acceptance (the handler's wait ends with
//!    [`api::UpgradeError::NotCompleted`]), report
//!    [`api::SendFailure::Rejected`], and close the HTTP/1.1 connection or
//!    reset the stream (`INTERNAL_ERROR`, `H3_INTERNAL_ERROR`). If it does,
//!    write the acceptance head of the protocol in use (101 in HTTP/1.1, 200
//!    to an extended `CONNECT`), then call
//!    [`api::UpgradeAccepted::complete`] with the connection.
//!
//! ## HTTP/3 behind the same types
//!
//! Nothing here names TCP or a wire format. An HTTP/3 driver (T-HT-07)
//! builds heads from QPACK-decoded fields ([`api::Headers::from_fields`]),
//! with [`api::Version::Http3`] and a [`api::ConnectionInfo`] whose scheme is
//! `https` ([`api::RequestHead::new`] refuses `http`); its body chunks are QUIC
//! stream frames as `Bytes`; a stream reset closes the exchange's events; an
//! extended `CONNECT` (RFC 9220) is an [`api::Upgrade`]; `streams`,
//! `ping_interval` and `ping_timeout` of the limits apply as to HTTP/2.
//! [`api::RequestHead::new`] takes an [`api::ConnectionInfo`] for each
//! request, so a QUIC connection whose peer address migrates gives each
//! request the peer it arrived from (same `id`, current `peer`).
//!
//! ## Decisions, and the alternatives rejected
//!
//! 1. **Borrowed head, not `http::Request` and its `HeaderMap`.** A header
//!    map hashes and allocates per request, fixes a third-party version into
//!    the contract, and would make the offset-recording HTTP/1.1 parser that
//!    T-PF-03 may write build one. Borrowed slices cost nothing; work that
//!    outlives the borrow copies the head once
//!    ([`api::RequestHead::to_owned_head`]). [`api::Headers`] accepts both a
//!    slice of fields (a driver over hyper) and a buffer with offsets (a
//!    hand-written parser, and the owned copy). The borrow ends when `serve`
//!    completes, so these pay one copy each, to be budgeted by the benches
//!    of T-WR-02 and T-ST: a streaming response whose producer reads `req`,
//!    an `after_response` block that reads `req`, and a WebSocket connection
//!    whose opening turn reads `req` after the 101 is returned (§16.4(2)).
//!    A request unwound after a disconnect does not (obligation 6).
//! 2. **A returned response, not a push writer.** The plan's "response writer
//!    that takes a head and then bytes, a file range or a pull stream" is a
//!    returned [`api::Response`] whose head the driver writes first and whose
//!    body the driver pulls. A writer the handler pushes into was rejected:
//!    hyper, h2 and the HTTP/3 stacks all take back a response and poll its
//!    body, so a push writer needs a channel and the handler running beside
//!    the body (a task per exchange, or a hand-made joint future); "exactly
//!    one response" becomes a run-time check instead of the type of `serve`;
//!    and back-pressure becomes an await per chunk, where a pull stream is
//!    polled only when the connection can take more, which is the rendezvous
//!    of §16.2(3).
//! 3. **Owned outbound bytes, not slices borrowed from the handler.** A
//!    returned response outlives the handler's future, and a region value
//!    leaves its turn only by an explicit copy (D5, plan ch. 4.5). Encoders
//!    write straight into `Bytes`, and the constant parts of planned markup
//!    are shared from the image (`Bytes::from_static`, `Bytes::from_owner`),
//!    so nothing is copied twice.
//! 4. **No `Send`.** Workers are thread-per-core and counts are not atomic
//!    (D5, ch. 4.7); a connection never leaves its worker. `Send` bounds
//!    would cost atomics in every shared cell, forbid `Rc`-based drivers and
//!    invite the work stealing the plan excludes. The cost falls on the
//!    drivers: hyper and h2 run on a local executor, and a QUIC stack that
//!    expects `Send` (quinn, h3) hands each request stream to a local task
//!    on the connection's worker, which owns the head's storage and keeps
//!    polling `serve` after a disconnect.
//! 5. **A concrete [`api::Body`], not a handler generic over a body type.**
//!    The web runtime keeps a body in turn state (as a `stream<bytes>`
//!    handle) without a type parameter through the pipeline. An empty body
//!    and a body that arrived with the head need no allocation; only a body
//!    still arriving is boxed. `Body` itself enforces the declared length,
//!    the route's limit and stickiness of failures, the same for every
//!    driver.
//! 6. **Events as one shared primitive, not a trait each driver
//!    implements.** One meaning for every driver: flags are sticky, the
//!    earliest shutdown deadline wins, and a driver that drops its side
//!    closes the exchange, so nobody waits forever. Flags are read without
//!    polling, as a `signal_check` needs. Memory is bounded for the life of
//!    a connection: each handle and each waiting future owns one waker slot,
//!    given back when it is dropped, so a socket whose every message turn
//!    waits on the events keeps no more than the waiters alive now. Note
//!    that a normal end of the exchange also reads as closed; only the web
//!    runtime knows whether that is a cancellation (§11.5).
//! 7. **Checked constructors only.** Every public constructor validates
//!    (linear in the head, once per request). Unchecked constructors for
//!    drivers that already validated were rejected until measurements
//!    (T-PF-03) show the second pass matters; adding one is a contract change.
//! 8. **An upgrade is the late acceptance of the exchange's own offer.**
//!    [`api::Upgrade::offer`] makes two halves sharing a token: the
//!    [`api::Upgrade`] goes to the handler in the request, the
//!    [`api::UpgradeOffer`] stays with the driver. Only
//!    [`api::Upgrade::accept`] makes an upgrade body, and the driver writes
//!    it only when its offer answers it (obligation 8), so no handler can
//!    upgrade a request that did not ask, answer one exchange with another's
//!    offer, or upgrade from a refusal. The token costs one small allocation
//!    per offered upgrade, none otherwise. A type-level binding (a lifetime
//!    or a brand on the exchange) was rejected: the acceptance must outlive
//!    `serve` (the opening turn continues after the 101, §16.4(2)) and pass
//!    through the web runtime's turn state. What differs for WebSocket
//!    on HTTP/2 and HTTP/3 (200, `:protocol`, no accept key) stays in the
//!    driver. The handler may still answer anything else first (§16.4(2)).
//! 9. **Step-1 refusals rendered by the handler, not fixed bytes in the
//!    driver.** §13.4 puts its headers on every response and §13.6(4)
//!    applies the error rules before a route is matched; the driver reports a
//!    [`api::RefusalCause`] with what it read and writes what the handler
//!    gives back. `refuse` returns a future, like `serve`, because an
//!    `error_page` is a continuation turn that may suspend (§13.6(3)) and the
//!    head is chosen only after it ran (its fallback is the problem
//!    document); a synchronous `refuse` would have fixed every step-1 answer
//!    to a constant. Being able to suspend, a refusal is an exchange with
//!    [`api::Events`] of its own, so a disconnect or shutdown reaches it as
//!    it reaches `serve`. Dropping a pending `refuse` future on a close was
//!    rejected: it would give refusals a cancellation unlike every other
//!    turn's (§11.5(3) unwinds in place).
//! 10. **Proxy rules on this side, in the head's constructor.** A pure
//!     function, tested here; T-HT-02 supplies [`api::TrustedProxies`] from
//!     `server.trusted_proxies` and does not apply the rules a second time.
//!     The specification is silent on the reading; [`api::resolve_client`]
//!     states the one taken, which believes least and never lets a client
//!     choose `req.ip`: headers of a trusted peer that cannot be believed
//!     (both families, a malformed `Forwarded`) refuse the request
//!     ([`api::HeadError::Forwarding`], a 400) rather than fall back to the
//!     peer, which a client could provoke to pass as the proxy.
//! 11. **Room to grow.** Every public enum but [`api::Scheme`] (a closed
//!     set) and the open structs (`HeadParts`, `Client`, `Request`,
//!     `Refusal`, `ConnectionInfo`, `ConnectionLimits`) are
//!     `#[non_exhaustive]`, so a new refusal cause, upgrade protocol,
//!     failure, head part or limit is an addition, not a break; a `match`
//!     outside the crate keeps a wildcard arm. A
//!     connection whose peer is not a socket address (a Unix-domain
//!     listener) would still break [`api::ConnectionInfo`]; trailers on
//!     bodies would be a new trait method with a default, not a break.
//!
//! The [`api::memory`] transport is a driver over values, for tests of
//! handlers before and apart from the protocol drivers.

pub mod api;
pub mod body;
pub mod compress;
pub mod disconnect;
pub mod files;
pub mod h1;
pub mod h2;
pub mod h3;
pub mod limits;
pub mod listen;
pub mod shutdown;
pub mod tls;
pub mod ws;
