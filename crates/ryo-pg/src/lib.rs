//! PostgreSQL connections, pool, pipelining, transactions, statement
//! description and notifications. Knows no Ryo type (plan ch. 4.9) and
//! depends on no crate of the workspace.
//!
//! [`api`] is the contract (task T-PG-01): what the data runtime asks of a
//! database connection. The other modules implement it (T-PG-02 to
//! T-PG-04). This note gives the model, the evidence of spike SP-2 (plan
//! ch. 20.2) that chose how to build it, the alternatives rejected, and who
//! uses what.
//!
//! # The model
//!
//! - **Threads.** Each worker thread runs its own single-threaded executor
//!   (plan ch. 4.7). The traits [`api::Database`] and [`api::Lease`] return
//!   futures that need not be `Send`, and the runtime is generic over one
//!   implementation (static dispatch): the real client in production, the
//!   [`api::fake`] in tests.
//! - **Two ways to a connection** (§19.2). A turn with no transaction sends
//!   each statement on the **shared lane**, [`api::Database::run_shared`]: one
//!   statement, committed as soon as it completes, pipelined with other turns'
//!   statements on a connection the worker shares. A turn with a transaction
//!   takes a **lease**, [`api::Database::lease`]: a connection of its own
//!   until the lease is dropped, which returns it (the pool rolls back an
//!   open transaction, or closes the connection).
//! - **Flights.** On a lease the runtime sends [`api::Flight`]s: a list of
//!   steps (`BEGIN` first, statements, savepoints, `NOTIFY`, `COMMIT` or
//!   `ROLLBACK` last) that is sent together and answered together. Each step
//!   is one statement of the extended protocol (`Parse`, `Bind`, `Describe`
//!   of the portal for a statement, `Execute`), and the flight ends with
//!   **one** `Sync`. So: the first statement travels with its `BEGIN`, the
//!   held effects with their `COMMIT` (§19.4, §19.5); after a failure the
//!   server skips the remaining steps; a flight without `BEGIN` on an idle
//!   connection is one implicit transaction, all or nothing, committed at
//!   the `Sync`. The [`api::FlightReply`] has a result for each statement
//!   before the failure, the [`api::Failure`] if any (which step, or the
//!   `Sync` after every step was answered; what error; whether in doubt),
//!   and the transaction status the server reported. A `COMMIT` that the
//!   server answers `ROLLBACK` (the transaction had failed) is a failure, not
//!   a success; a `COMMIT` answered `COMMIT` is a commit even if the
//!   connection is lost before the flight's end
//!   ([`api::FlightReply::committed`]).
//! - **Statements** ([`api::Statement`]) are their text and parameter type
//!   codes, identified by content with a fingerprint fixed across processes,
//!   so an implementation can cache prepared statements by it.
//! - **Values** cross as slices in the binary format, each with a type code
//!   ([`api::TypeOid`]): [`api::Params`] in, [`api::Rows`] out. `NULL` and the
//!   empty value are distinct. Each is one buffer plus a table of offsets:
//!   one allocation per flight's parameters, one per result's values, and
//!   access by index in constant time. Decoding a value into a Ryo value is
//!   the data runtime's (T-DR-03), against the codecs of T-PG-02.
//! - **Errors** ([`api::DbError`]) are classified into [`api::ErrorKind`]: cannot
//!   serialise (40001), deadlock (40P01), unique (23505), foreign key
//!   (23503), check (23514), not null (23502), cancelled (57014, or a
//!   deadline), connection lost (a `FATAL` or `PANIC` whatever its code, or
//!   the socket failing; a class-08 code at severity `ERROR` leaves the
//!   session alive and is other) and other, keeping the SQLSTATE and the
//!   fields that name the constraint, table and column. Only the first two
//!   are retryable (§19.3). A failure is **in doubt** when the connection
//!   was lost at a step the server had not answered (a `FATAL` included),
//!   or at the `Sync` of an implicit transaction, or when the shared lane
//!   stopped waiting or closed a connection a statement left in a
//!   transaction: the runtime cannot know whether it took effect, nor
//!   whether a flight's `COMMIT` did ([`api::FlightReply::commit_in_doubt`]).
//!   A write that fails is such a loss unless the implementation knows that
//!   no byte of the flight reached the socket; then, as when the deadline
//!   had passed, the lease was broken or there was no connection, the
//!   flight was never sent and nothing is in doubt
//!   ([`api::FlightReply::not_sent`]). The one rule is on [`api::Failure`],
//!   and the reply's constructors check what they can of it.
//! - **Time.** Every call takes a [`api::Deadline`] (§11.5(6)); a commit
//!   flight is sent without one (§11.5(5)). A deadline that has passed
//!   before sending sends nothing ([`api::FlightReply::not_sent`]). On a
//!   lease, a deadline that passes mid-flight, or a `send` future dropped
//!   because the turn was stopped (§11.5(3)), makes the implementation send
//!   a cancel request for that connection ([`api::Lease::send`]); the
//!   shared lane and `describe` send none, since the backend may be running
//!   another turn's statement, and only stop waiting (specification issue
//!   SFI-49).
//! - **The fake** ([`api::fake`]) replays a [`api::fake::Recording`], written by
//!   hand with failures injected at any step, or captured from a real server
//!   through [`api::fake::Recorder`].
//!
//! # Spike SP-2
//!
//! The question (plan ch. 20.2): build on `tokio-postgres`, or on
//! `postgres-protocol` beneath it with a connection loop of our own? Asked
//! of both: can `BEGIN`, a statement and the `Sync` go as one write; can a
//! prepared statement be described without being run; can a transaction be
//! pipelined. The tests are in `tests/sp2/` (run them as their module
//! documentation says): a wrapper around the socket counts each successful
//! write call and the protocol messages that start in it, and counts round
//! trips as runs of writes with no read between. For `postgres-protocol`
//! the spike has its own connection loop (`tests/sp2/wire.rs`, test code)
//! that implements this contract, and the live tests of the contract run
//! over it, except for what stops a statement already sent, which T-PG-03
//! and T-PG-04 build: it honours a deadline only before sending (no cancel
//! request and grace period when a deadline passes mid-flight), and a
//! dropped `send` marks the lease broken but sends no cancel request. It
//! also has no pool or fair queue (each lease opens a connection, within
//! its deadline), no TLS and no prepared-statement cache, and its shared
//! lane does not pipeline.
//!
//! Measured on one machine (macOS, PostgreSQL 17.12, Unix socket,
//! `tokio-postgres` 0.7.19, `postgres-protocol` 0.6.13). Message letters
//! are the protocol's: `P` Parse, `B` Bind, `D` Describe, `E` Execute, `S`
//! Sync, `Q` simple query.
//!
//! | Question | `postgres-protocol`, own loop | `tokio-postgres` |
//! |---|---|---|
//! | `BEGIN` + statement + `Sync` as one write | Yes: 1 write `PBEPBDES` of about 200 bytes (the count varies with the generated table name), 1 round trip. A whole transaction (`BEGIN`, two `INSERT`s, `COMMIT`) is also 1 write, 1 round trip | Not as a unit. `transaction()` + `query` + `commit()`: 3 writes `Q`, `BES`, `Q`, 3 round trips. `join!(batch_execute("BEGIN"), execute(..))` leaves in 1 write `QBES`, but only because both requests are queued before the connection task runs (on a 2-thread runtime, two runs sent 199 and 196 of 200 such pairs in 1 write and the rest in 2); and they are two requests with two `Sync`s: a failed `BEGIN` does not stop the `INSERT`, which then commits on its own |
//! | Describe without running | Yes: `Parse` + `Describe` of the statement + `Sync`, 1 write `PDS`; an `INSERT … RETURNING` is not run; parameter types are inferred and columns given | `prepare`: 1 write `PDS`, not run. But for a type that is not built in (an enum) it looks the type up: 5 writes, 5 round trips |
//! | Pipelined transaction | Yes: the flight is the transaction. After a failed step the server skips the rest (tags `BEGIN`, `INSERT 0 1`, one error, status `E`); a failed `BEGIN` stops the steps after it; three flights in one write fail independently; `ROLLBACK TO SAVEPOINT` travels with the next statement | Requests pipeline, each with its own `Sync`, so no step is skipped. `COMMIT` after a failed statement returns `Ok(())`: the server answers `ROLLBACK` and the client does not report it |
//!
//! A one-row `INSERT` transaction, median of 5 rounds of 1,000, with
//! `synchronous_commit` off so that the figures show round trips, not the
//! disk (two runs; the second within 3% of the first):
//!
//! | Variant | Round trips | µs per transaction |
//! |---|---|---|
//! | `tokio-postgres` `transaction()`, `execute`, `commit()` | 3 | 144.7, 141.9 |
//! | `tokio-postgres` `join!(BEGIN, INSERT)`, then `COMMIT` | 2 | 105.6, 103.5 |
//! | Own loop: `BEGIN` + `INSERT` flight, then `COMMIT` flight | 2 | 76.3, 74.5 |
//! | Own loop: one flight `BEGIN`, `INSERT`, `COMMIT` | 1 | 55.4, 54.7 |
//!
//! On a local socket a round trip costs little; across a network the gap
//! grows with each one saved.
//!
//! Also established by the same tests: a `NOTIFY` payload of 7,999 bytes is
//! accepted and one of 8,000 refused (22023), and so is a channel name of
//! 63 bytes against 64 ([`api::MAX_NOTIFY_PAYLOAD`],
//! [`api::MAX_IDENTIFIER_LEN`]); a statement of 65,535 parameters binds
//! ([`api::MAX_PARAMS`]); every [`api::TypeOid`] constant names the type the
//! server gives that OID; and the live tests produce each error kind from
//! the server (two writers in write skew give 40001, crossed row locks
//! 40P01, `statement_timeout` 57014; a backend terminated while idle makes
//! the next flight fail with a lost connection; a step that terminates its
//! own backend inside a transaction gets a `FATAL` at that step, reported
//! in doubt, and a new session then shows that the server rolled the
//! transaction back) and replay a recorded run in the fake with equal
//! results. [`api::MAX_MESSAGE_LEN`] is taken from the server's source and
//! not tested.
//!
//! **Decision: build on `postgres-protocol`, with a connection loop of our
//! own (T-PG-02).** The flight is the unit of this contract and
//! `tokio-postgres` cannot send several statements under one `Sync`: what
//! it coalesces depends on scheduling, and the steps stay independent. Its
//! type lookups add round trips the runtime does not see, it reports a
//! rolled-back `COMMIT` as success, and every connection is a task fed by a
//! channel, a hop that a thread-per-core worker does not need. The two
//! rows of two round trips above are consistent with that cost: the own
//! loop is faster although it parses the `INSERT` again each time where
//! `tokio-postgres` binds a prepared one (the rows also differ in how
//! `BEGIN` is sent and in the isolation level, so they do not isolate it).
//! `postgres-protocol` gives the frontend messages, SCRAM and MD5; the loop
//! of the spike shows the rest is small. Its parsed backend messages are
//! read through the `fallible-iterator` trait, which the workspace does not
//! depend on; the spike parses backend messages itself.
//!
//! # Alternatives rejected
//!
//! - **`tokio-postgres`'s client underneath**: see the decision above.
//! - **Trait objects** (`dyn Database`): a trait with async methods is not
//!   object-safe without boxing every future. One implementation is chosen
//!   when the program starts, and tests choose the fake by type.
//! - **`Send` futures**: the workers are thread-per-core; requiring `Send`
//!   would force shared, locked state into the client for no gain.
//! - **Text format** for values: binary is exact and cheaper to decode, and
//!   needs no locale or output settings.
//! - **Typed values** (an enum of Rust values) in the contract: it would add
//!   a copy and a second value model between the wire and Ryo's values; the
//!   data runtime decodes from the bytes directly.
//! - **One `Sync` per statement**: then a failed step does not stop the rest,
//!   and a failed `BEGIN` lets the statement after it commit on its own (shown
//!   above with `tokio-postgres`).
//! - **Simple-query control statements** (`Q` for `BEGIN`, `COMMIT`): a
//!   simple query carries its own `Sync` and so ends the flight's unit.
//! - **Raw protocol messages as the flight**: a caller could build a flight
//!   whose reply cannot be matched to its steps. Steps keep the rules
//!   checkable when the flight is built (`BEGIN` only first, `COMMIT` or
//!   `ROLLBACK` only last, parameters of the statement's types, `NOTIFY`
//!   limits). The rules are on steps: a statement's text is not parsed, so
//!   a statement whose text is itself `BEGIN` or `COMMIT` is not seen by
//!   them ([`api::Flight`]); what the shared lane does about one is in
//!   [`api::Database::run_shared`].
//! - **Recognising transaction control in a statement's text**: refusing a
//!   statement whose first keyword is `BEGIN`, `COMMIT` and the like would
//!   decide in the client what the specification leaves open (the language
//!   does not parse SQL, §20.1(1); whether §20.3 rejects such statements is
//!   an open question for the integrator), and it would not reach session
//!   state (`SET`, `set_config`), which no lexical test can.
//! - **A row callback** instead of materialised [`api::Rows`]: the callback
//!   would run inside the connection loop while it owns the socket, and
//!   [`api::Rows`] costs one copy into one buffer.
//! - **Portals with a row limit** (cursors): the data runtime's statements
//!   return their whole result; a step kind can be added if a later task
//!   needs one.
//! - **`bytes::Bytes` or other third-party types in the contract**: the
//!   contract is frozen, and its public types are the standard library's.
//! - **Savepoint names as text**: a [`api::SavepointId`] needs no quoting and
//!   cannot inject SQL.
//! - **`NOTIFY channel, 'payload'`**: needs quoting; [`api::NOTIFY_SQL`] binds
//!   both as parameters.
//! - **A cancellation token argument**: a [`api::Deadline`] and dropping the
//!   future cover the two ways a turn stops waiting (§11.5).
//! - **Retrying inside the client**: only the transaction manager can run a
//!   turn's work again (§19.3).
//! - **`#[non_exhaustive]` on [`api::ErrorKind`]**: consumers match it
//!   exhaustively, so a new kind is a visible change to the contract.
//! - **Class `08` as a lost connection**: the session survives such a code
//!   at severity `ERROR` (the live suite gets the server's own `08P01` for
//!   a `Bind` with too few values, and `08006` raised by a function, and
//!   uses each session afterwards), and calling it lost would
//!   force a healthy connection to be closed, on the shared lane with other
//!   turns' statements failing in doubt. The severity decides.
//! - **A `FATAL` as a known failure, not in doubt**: the message does not
//!   say how far the step it answers got (whether a `COMMIT` it answers had
//!   reached the server's log, say), so the reading that promises less is
//!   kept: the unanswered steps are in doubt. The live suite shows what
//!   this costs: a `FATAL` at a step before the `COMMIT` of an explicit
//!   transaction is reported in doubt, although the server rolled the
//!   transaction back.
//! - **`completed` with status `Broken`** for a connection lost after every
//!   step was answered: for an implicit transaction the commit at the
//!   `Sync` is then in doubt, which a reply without a failure cannot say.
//!   Such a loss is a failure at the `Sync`
//!   ([`api::FlightReply::failed_at_sync`]), and
//!   [`api::FlightReply::committed`] reports a `COMMIT` that was answered.
//!
//! # Consumers
//!
//! - **T-DR-01** (transactions and retry): leases, flights with
//!   [`api::Begin`] and `COMMIT`, [`api::ErrorKind::is_retryable`],
//!   [`api::FlightReply::committed`] and in-doubt commits, and the fake for
//!   its unit tests. It should also check [`api::FlightReply::status`]
//!   against the status it expects after each flight, since a statement's
//!   text can end or open a transaction unseen ([`api::Flight`]). Which [`api::Begin`] gives the
//!   read-only snapshot of §19.2 is its choice; every combination exists.
//! - **T-DR-02** (held effects and savepoints): savepoint steps, `NOTIFY` in
//!   the commit flight, [`api::StepOutcome`].
//! - **T-DR-03** (statements and rows): [`api::Statement`], [`api::Params`],
//!   [`api::Rows`], [`api::Column`], [`api::Database::describe`] (§20.3).
//! - **T-DR-04** (runtime tables, `once`, idempotent requests): flights and
//!   the shared lane, [`api::ErrorKind::UniqueViolation`] with the constraint
//!   name.
//! - **Implementers**: T-PG-02 (connections, codecs: `conn`, `types`),
//!   T-PG-03 (pool, shared lane, leases: `pool`, `lane`), T-PG-04 (describe,
//!   errors from the server's fields, cancellation, notifications:
//!   `describe`, `error`, `notify`). Listening for notifications is a surface
//!   of its own, added beside this one.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod api;
pub mod cancel;
pub mod conn;
pub mod describe;
pub mod error;
pub mod lane;
pub mod notify;
pub mod pool;
pub mod types;
