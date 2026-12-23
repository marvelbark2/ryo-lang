//! Notifications: listening for them on a connection of its own
//! ([`Listener`]), and what a sender can rely on. Owned by T-PG-04 (Describe,
//! errors, cancellation and notifications).
//!
//! # Listening
//!
//! One listener serves the whole process. [`Listener::new`] gives a handle,
//! which every thread can have a clone of, and a future that does the work and
//! stays on the thread that runs it. [`Listener::subscribe`] gives a
//! [`Subscription`], whose events are read one by one:
//!
//! | Event | Says |
//! |---|---|
//! | [`Event::Listening`] | From here on nothing is missed without a word. The first event, and it comes once |
//! | [`Event::Notification`] | Someone sent this |
//! | [`Event::Gap`] | Something may be missing here |
//!
//! ```no_run
//! # use ryo_pg::conn::Connector;
//! # use ryo_pg::notify::{Event, Listener, Options};
//! async fn run(connector: Connector) {
//!     let (listener, work) = Listener::new(connector, Options::default());
//!     let mut orders = listener.subscribe("orders").unwrap();
//!     let consumer = async {
//!         while let Some(event) = orders.next().await {
//!             match event {
//!                 Event::Listening | Event::Gap => println!("read the table"),
//!                 Event::Notification { payload, .. } => println!("order {payload}"),
//!             }
//!         }
//!     };
//!     tokio::join!(work, consumer);
//! }
//! ```
//!
//! # What a gap means
//!
//! A gap comes for one of two reasons, and a consumer treats both alike:
//!
//! - **The connection was lost.** Each subscription that had its `Listening`
//!   gets one gap for the loss, whether the next attempt succeeds or the
//!   twentieth, or a connection opens and is lost before the server listens.
//!   The gap comes when the server listens on the channel again, not when the
//!   loss is noticed: a consumer that then reads its tables sees everything
//!   that is older than the notifications after the gap. A subscription that is
//!   made during the loss has missed nothing it was promised, and gets its
//!   `Listening` only.
//! - **The consumer was too slow.** A queue holds [`Options::queue`] events
//!   (the `Listening` is one of them). What finds no place is dropped, and one
//!   gap stands where it would have been. The listener never waits for a
//!   consumer: the server can shorten its queue, which all sessions share, only
//!   as far as the slowest listening session has read.
//!
//! Two gaps never stand side by side in a queue: the second would say nothing
//! that the first does not.
//!
//! A server can hand over a notification before it says that the `LISTEN` for
//! its channel is done. It is held back, and comes after the `Listening` or the
//! gap. The channels that were confirmed before do not wait for that, and
//! nothing is gathered: a notification goes to the queues when it is read.
//!
//! # The connection
//!
//! - It is opened at once, not with the first subscription, so that
//!   [`Listener::status`] tells early whether there is one.
//! - However many subscribe to a channel, the server hears one `LISTEN`, and an
//!   `UNLISTEN` once nobody is left. One flight is under way at a time, and has
//!   all that has changed since the one before. After a loss that is every
//!   channel, and since a flight is one transaction, all of them take effect or
//!   none.
//! - The server takes a time for such a flight that grows with the square of
//!   the channels: 0.7 s for 20,000 and 2.7 s for 40,000 have been measured.
//!   Who has more of them than that gives [`Options::answer`] a longer time, or
//!   puts several into one channel. A flight that takes too long is a loss, and
//!   the next one is no shorter.
//! - A server that refuses a `LISTEN`, as a standby does, is no better than one
//!   that is gone: the connection is given up and the next attempt follows.
//! - The first attempt to connect is made at once, the second after
//!   [`Options::first_pause`], and from then on each pause is twice the one
//!   before, up to [`Options::longest_pause`]. Each is shortened at random, to
//!   no less than half of it, so that the processes of an application do not
//!   all come back at the same moment. A connection that has listened for
//!   [`Options::steady`] starts the count anew; one that is lost sooner does
//!   not, or a server that drops every session would be asked without a pause.
//!   The listener never gives up, not even when it has never had a connection.
//! - Keepalive tells of a server that is gone only after the system's times,
//!   often hours. So after [`Options::silence`] without a message the server is
//!   asked for a sign of life (a `Sync`, which runs nothing). A question that
//!   gets no message within [`Options::answer`], a `LISTEN` among them, is a
//!   loss.
//! - Behind a pooler that lends its sessions by the transaction, `LISTEN` does
//!   nothing useful. The listener needs a way to the server itself.
//!
//! # The end
//!
//! The work ends by [`Listener::stop`], when its future is dropped, and with
//! the last of the handles and subscriptions. The subscriptions then give what
//! is still in their queues, and `None` after it.
//!
//! # What it costs
//!
//! A notification that somebody wants allocates once, for its payload, which
//! all subscriptions share. A lock is taken for each message and for each
//! queue that an event goes to, for a few instructions each.
//!
//! # Sending
//!
//! [`Flight::notify`](crate::api::Flight::notify) adds a notification to a
//! flight, normally the one with the `COMMIT` (§19.5). The callers rely on
//! this:
//!
//! - It goes out **with the commit**, and never if the transaction, or the
//!   savepoint it was sent after, is rolled back. Outside a transaction it goes
//!   out with the flight.
//! - All sessions that listen receive the notifications in one order: **as the
//!   transactions committed**, and within one as they were sent.
//! - **A repetition within one transaction**, the channel and the payload the
//!   same, arrives once. From two transactions both arrive. Who needs both of
//!   one transaction makes them differ, with a number, say.
//! - A payload has at most
//!   [`MAX_NOTIFY_PAYLOAD`](crate::api::MAX_NOTIFY_PAYLOAD) **bytes**, not
//!   characters. `Flight::notify` refuses a longer one before it is sent; the
//!   server itself would do it with 22023.
//! - The channel's name is taken as it is, upper case and all. (`LISTEN` folds
//!   a name that is not quoted. The listener quotes it, so the same text names
//!   the same channel on both sides.)
//! - The server has one queue for all databases, of 8 GiB. While it is full, a
//!   transaction that sends fails at its `COMMIT`, with 54000. (Taken from the
//!   server's documentation, not tried.) A session that listens and stays in a
//!   transaction, or does not read, is what fills it.
//! - A session hears its own notifications too, if it listens.
//!
//! Two consumers use this differently. For *topics* (§16.6) the payload is the
//! message, or the key of one that is stored because it is too long; the order
//! matters, and since nothing says what was lost, a gap is the end of the
//! streams on that channel. For *job workers* a notification is only a reason
//! to look at their table. The `Listening` and each gap are two more, and so a
//! payload that never came costs them nothing.
//!
//! # Interim
//!
//! The numbers in [`Options::default`] are choices, not rules: 1,024 places,
//! pauses from 100 ms to 10 s, 10 s until a connection counts as steady, 30 s
//! of silence and 10 s for an answer.
//!
//! # Alternatives rejected
//!
//! - **A gap when the loss is noticed.** A consumer would read its tables
//!   before the server listens again, and miss what is sent between the two.
//! - **An error in place of a gap**, or the end of the subscription: every
//!   consumer would have to subscribe anew, and all of them would do it in the
//!   same moment.
//! - **Listening on the connections of the pool**: a lease would come with the
//!   notifications of others, and the pool would have to keep connections from
//!   being closed. And while a session has a transaction open, the server
//!   delivers nothing to it.
//! - **A connection for each worker thread**: the server wakes every session
//!   that listens for each commit that sends.
//! - **`tokio::sync::broadcast`**: it drops the oldest events and says how
//!   many; here the place of what is missing matters, and a gap must be able to
//!   join the one before it.
//! - **A channel for the subscriptions that come and go**: it can be full, or
//!   closed, and `subscribe` would have to wait or fail. A list under a lock
//!   does neither.
//! - **A flight for each subscription as it comes**, several under way at once:
//!   each channel would need a state for every order in which they can be
//!   answered.
//! - **Unbounded queues**: one consumer that hangs would take the process with
//!   it.
//! - **The whole of a payload logged** or shown in an error: it is the
//!   application's.

mod channels;
mod driver;
mod mailbox;
#[cfg(test)]
mod model;

use std::fmt;
use std::future::{Future, poll_fn};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use crate::api::{DbError, MAX_IDENTIFIER_LEN};
use crate::conn::Connector;

use channels::Channels;
use driver::Driver;
use mailbox::{Mailbox, lock};

/// The numbers a [`Listener`] works with. The defaults are for production
/// (and interim); a test takes smaller ones. A time that is not to end is
/// [`Duration::MAX`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Options {
    /// The events that wait for one subscription; at least one. 1,024.
    pub queue: usize,
    /// The pause before the second attempt to connect; the first is made at
    /// once. 100 ms.
    pub first_pause: Duration,
    /// The longest pause between two attempts. 10 s.
    pub longest_pause: Duration,
    /// How long a connection has to listen for the pauses to begin again from
    /// the first. 10 s.
    pub steady: Duration,
    /// How long the server may say nothing before it is asked whether it is
    /// there. 30 s.
    pub silence: Duration,
    /// How long it then may take to say anything; the same for the answer to a
    /// `LISTEN`. 10 s.
    pub answer: Duration,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            queue: 1_024,
            first_pause: Duration::from_millis(100),
            longest_pause: Duration::from_secs(10),
            steady: Duration::from_secs(10),
            silence: Duration::from_secs(30),
            answer: Duration::from_secs(10),
        }
    }
}

/// What a [`Subscription`] tells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The server listens on the channel. From here on nothing is missed but
    /// where a [`Event::Gap`] says so. Always the first event, and never a
    /// later one.
    Listening,
    /// A notification.
    Notification {
        /// What was sent with it; empty if nothing was.
        payload: Arc<str>,
        /// The server process of the session that sent it
        /// ([`BackendKey::process_id`](crate::conn::BackendKey::process_id)).
        process_id: i32,
    },
    /// Notifications may be missing between the event before this one and the
    /// one after it. See the [module](self).
    Gap,
}

/// Whether the listener does its work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// It has a connection, on which the server listens to every channel that
    /// was wanted when it was opened.
    Listening,
    /// It does not listen, or not yet, or not any more.
    NotListening {
        /// Since when.
        since: Instant,
        /// What went wrong last: how the connection was lost, or why another
        /// could not be opened or would not listen. `None` as long as nothing
        /// has gone wrong.
        reason: Option<DbError>,
    },
}

/// Why a name is refused as the name of a channel: it is empty, longer than
/// [`MAX_IDENTIFIER_LEN`] bytes, or contains a NUL. The rules are those of
/// [`Flight::notify`](crate::api::Flight::notify), so whatever can be sent to
/// can be listened on.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct InvalidChannel;

impl fmt::Display for InvalidChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the name of a channel has 1 to {MAX_IDENTIFIER_LEN} bytes and no NUL"
        )
    }
}

impl std::error::Error for InvalidChannel {}

/// The handle of the process's listener. The [module](self) describes what it
/// does.
///
/// A clone is another handle of the same listener, for another thread, say.
pub struct Listener {
    shared: Arc<Shared>,
}

impl Listener {
    /// A listener that connects with `connector`, and its work.
    ///
    /// Nothing happens until the future is run. It needs a Tokio runtime with
    /// its I/O and time drivers, and one thread, since it is not `Send`.
    pub fn new(
        connector: Connector,
        options: Options,
    ) -> (Listener, impl Future<Output = ()> + 'static) {
        let shared = Arc::new(Shared {
            options,
            state: Mutex::new(State {
                handles: 1,
                subscriptions: 0,
                stopped: false,
                ended: false,
                changes: Vec::new(),
                status: Status::NotListening {
                    since: Instant::now(),
                    reason: None,
                },
            }),
            changed: tokio::sync::Notify::new(),
        });
        let work = Driver::new(connector, Arc::clone(&shared)).run();
        (Listener { shared }, work)
    }

    /// Subscribes to a channel. The name is taken as it is: upper and lower
    /// case differ, and any character may be in it but NUL.
    ///
    /// Does not wait. The first event, [`Event::Listening`], says when the
    /// subscription has begun. After the end of the listener there is none:
    /// [`Subscription::next`] gives `None` at once.
    pub fn subscribe(&self, channel: &str) -> Result<Subscription, InvalidChannel> {
        if channel.is_empty() || channel.len() > MAX_IDENTIFIER_LEN || channel.contains('\0') {
            return Err(InvalidChannel);
        }
        let channel: Arc<str> = channel.into();
        let mailbox = Arc::new(Mailbox::new(self.shared.options.queue));
        self.shared.change(|state| {
            state.subscriptions += 1;
            let change = Change::Join(Arc::clone(&channel), Arc::clone(&mailbox));
            if let Some(Change::Join(_, mailbox)) = state.note(change) {
                mailbox.end();
            }
        });
        Ok(Subscription {
            shared: Arc::clone(&self.shared),
            channel,
            mailbox,
        })
    }

    /// Whether the listener listens, and if not, since when and why.
    pub fn status(&self) -> Status {
        lock(&self.shared.state).status.clone()
    }

    /// Ends the listener: its future says goodbye to the server and returns,
    /// and every subscription comes to its end.
    pub fn stop(&self) {
        self.shared.change(|state| state.stopped = true);
    }
}

impl Clone for Listener {
    fn clone(&self) -> Listener {
        lock(&self.shared.state).handles += 1;
        Listener {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.shared.change(|state| state.handles -= 1);
    }
}

impl fmt::Debug for Listener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Listener")
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

/// One subscriber to one channel. Dropping it ends the subscription.
///
/// It can be sent to the thread that reads it, and keeps the listener going by
/// itself.
pub struct Subscription {
    shared: Arc<Shared>,
    channel: Arc<str>,
    mailbox: Arc<Mailbox>,
}

impl Subscription {
    /// The channel's name.
    pub fn channel(&self) -> &str {
        &self.channel
    }

    /// The next event; waits for one as long as it takes. `None` after the end
    /// of the listener, once every event was read.
    ///
    /// The future can be dropped while it waits, and no event is lost: it takes
    /// one only when it completes.
    pub async fn next(&mut self) -> Option<Event> {
        poll_fn(|cx| self.poll_next(cx)).await
    }

    /// [`Subscription::next`] as a poll, for a task that does several things at
    /// once.
    pub fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Event>> {
        self.mailbox.poll_take(cx)
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.shared.change(|state| {
            state.subscriptions -= 1;
            state.note(Change::Leave(
                Arc::clone(&self.channel),
                Arc::clone(&self.mailbox),
            ));
        });
    }
}

impl fmt::Debug for Subscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Subscription")
            .field("channel", &self.channel)
            .finish_non_exhaustive()
    }
}

/// What the handles, the subscriptions and the future have in common.
struct Shared {
    options: Options,
    state: Mutex<State>,
    /// The future is to look at the state.
    changed: tokio::sync::Notify,
}

struct State {
    handles: usize,
    subscriptions: usize,
    stopped: bool,
    /// The future is gone; nobody takes the changes any more.
    ended: bool,
    /// What the future has not seen yet, in order.
    changes: Vec<Change>,
    status: Status,
}

enum Change {
    Join(Arc<str>, Arc<Mailbox>),
    Leave(Arc<str>, Arc<Mailbox>),
}

impl State {
    /// Notes a change for the future; gives it back if that is gone.
    fn note(&mut self, change: Change) -> Option<Change> {
        if self.ended {
            return Some(change);
        }
        self.changes.push(change);
        None
    }
}

/// Applies changes. Not under the lock: a subscriber that is woken by it may
/// want the lock itself.
fn apply(changes: Vec<Change>, channels: &mut Channels) {
    for change in changes {
        match change {
            Change::Join(name, mailbox) => channels.join(name, mailbox),
            Change::Leave(name, mailbox) => channels.leave(&name, &mailbox),
        }
    }
}

impl Shared {
    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut lock(&self.state));
        // The one future that waits for it, or the next time it does.
        self.changed.notify_one();
    }

    /// Passes the changes on to `channels`; false if the listener is to end.
    fn take_changes(&self, channels: &mut Channels) -> bool {
        let mut state = lock(&self.state);
        let changes = std::mem::take(&mut state.changes);
        let goes_on = !state.stopped && state.handles + state.subscriptions > 0;
        drop(state);
        apply(changes, channels);
        goes_on
    }

    fn listening(&self) {
        lock(&self.state).status = Status::Listening;
    }

    fn not_listening(&self, error: DbError) {
        let mut state = lock(&self.state);
        let since = match state.status {
            Status::Listening => Instant::now(),
            Status::NotListening { since, .. } => since,
        };
        state.status = Status::NotListening {
            since,
            reason: Some(error),
        };
    }

    /// The future is gone.
    fn end(&self, channels: &mut Channels) {
        let mut state = lock(&self.state);
        state.ended = true;
        let changes = std::mem::take(&mut state.changes);
        drop(state);
        apply(changes, channels);
        self.not_listening(DbError::connection_lost("the listener has ended"));
        channels.end();
    }
}
