//! The listener's own future: the connection, the wait for the next one, and
//! the clock.

use std::future::Future;
use std::hash::{BuildHasher, RandomState};
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;

use super::channels::Channels;
use super::{Options, Shared};
use crate::api::{DbError, Deadline, Flight, FlightError, Params, Statement, TxStatus};
use crate::conn::{Conn, Connector, Message, Unprepared};

pub(super) struct Driver {
    connector: Connector,
    shared: Arc<Shared>,
    channels: Channels,
    pauses: Pauses,
}

/// Why the listener is done with a connection.
enum End {
    /// The listener is to end.
    Stopped,
    Lost(DbError),
}

/// What there is to do next on a connection.
enum Turn {
    /// A message was dealt with.
    Heard,
    /// The server has done all that it was asked for.
    Ready,
    /// A subscription came or went, or the listener is to stop.
    Changed,
    /// The time set for the next message is over.
    Silent,
    Lost(DbError),
}

impl Driver {
    pub(super) fn new(connector: Connector, shared: Arc<Shared>) -> Driver {
        let options = &shared.options;
        Driver {
            connector,
            channels: Channels::new(options.queue),
            pauses: Pauses::new(options),
            shared,
        }
    }

    pub(super) async fn run(mut self) {
        loop {
            let pause = tokio::time::sleep(self.pauses.next());
            if self.unless_stopped(pause).await.is_none() {
                return;
            }
            let connector = self.connector.clone();
            // `connect_timeout` of the settings bounds it.
            let connecting = connector.connect(Deadline::NONE);
            let mut conn = match self.unless_stopped(connecting).await {
                None => return,
                Some(Ok(conn)) => conn,
                Some(Err(error)) => {
                    self.shared.not_listening(error.into_db_error());
                    continue;
                }
            };
            match self.listen(&mut conn).await {
                End::Lost(error) => {
                    self.shared.not_listening(error);
                    self.channels.lost();
                }
                End::Stopped => {
                    let limit = self.shared.options.answer;
                    // The subscribers need not wait for the goodbye.
                    drop(self);
                    let _ = tokio::time::timeout(limit, conn.close()).await;
                    return;
                }
            }
        }
    }

    /// Runs `work` to its end; `None` if the listener is to stop before that.
    async fn unless_stopped<T>(&mut self, work: impl Future<Output = T>) -> Option<T> {
        let shared = Arc::clone(&self.shared);
        let mut work = pin!(work);
        loop {
            if !self.take_changes() {
                return None;
            }
            tokio::select! {
                biased;
                outcome = &mut work => return Some(outcome),
                () = shared.changed.notified() => {}
            }
        }
    }

    /// Takes in the subscriptions that came and went; false if the listener is
    /// to end.
    fn take_changes(&mut self) -> bool {
        self.shared.take_changes(&mut self.channels)
    }

    /// Listens on one connection until it is lost or the listener is to end.
    async fn listen(&mut self, conn: &mut Conn) -> End {
        let shared = Arc::clone(&self.shared);
        let options = &shared.options;
        // Since when every channel that was wanted at first is listened on.
        let mut since = None;
        // When the last message came, or the last question was sent.
        let mut last = Instant::now();
        let mut timer = pin!(tokio::time::sleep_until(after(last, options.silence)));
        let error = loop {
            if !self.take_changes() {
                return End::Stopped;
            }
            if conn.replies_awaited() == 0 {
                let statements = self.channels.ask();
                if !statements.is_empty() {
                    match flight(&statements) {
                        // `message` reads the answers.
                        Ok(flight) => drop(conn.send(flight, &mut Unprepared)),
                        Err(error) => break DbError::connection_lost(error.to_string()),
                    }
                    last = Instant::now();
                } else if since.is_none() {
                    since = Some(Instant::now());
                    shared.listening();
                }
            }
            let awaited = conn.replies_awaited() > 0;
            let due = match awaited {
                true => after(last, options.answer),
                false => after(last, options.silence),
            };
            // A timer that ends too early is set again when it does, not at
            // every message.
            if due < timer.deadline() || timer.is_elapsed() {
                timer.as_mut().reset(due);
            }
            let turn = tokio::select! {
                biased;
                message = conn.message() => self.hear(message),
                () = shared.changed.notified() => Turn::Changed,
                () = &mut timer => Turn::Silent,
            };
            match turn {
                Turn::Changed => {}
                Turn::Heard => {
                    last = Instant::now();
                    // A burst that is read already would fill the queues of
                    // this thread's own consumers before they had a turn.
                    tokio::task::consume_budget().await;
                }
                Turn::Ready => {
                    last = Instant::now();
                    if since.is_none() {
                        // Before a subscriber hears of it.
                        since = Some(last);
                        shared.listening();
                    }
                    self.channels.confirmed();
                }
                Turn::Silent if Instant::now() < due => {}
                Turn::Silent if awaited => {
                    conn.close_now("the server did not answer in time");
                    let lost = conn.lost().cloned();
                    break lost.unwrap_or_else(|| DbError::connection_lost("silence"));
                }
                Turn::Silent => {
                    // A `Sync` alone. Nothing is encoded that could fail.
                    let _ = conn.request(|_| Ok(()));
                    last = Instant::now();
                }
                Turn::Lost(error) => break error,
            }
        };
        if let Some(since) = since {
            self.pauses.listened(since.elapsed());
        }
        End::Lost(error)
    }

    fn hear(&mut self, message: Result<Message<'_>, DbError>) -> Turn {
        match message {
            Ok(Message::Notification {
                process_id,
                channel,
                payload,
            }) => {
                self.channels.notify(channel, payload, process_id);
                Turn::Heard
            }
            Ok(Message::Ready(TxStatus::Idle)) => Turn::Ready,
            // The server would hold everything back until the transaction
            // ends, and nothing here begins one.
            Ok(Message::Ready(_)) => Turn::Lost(DbError::connection_lost(
                "the listening session is in a transaction",
            )),
            // The server will not listen: a standby, for example.
            Ok(Message::Error(fields)) => Turn::Lost(fields.to_error()),
            Ok(_) => Turn::Heard,
            Err(error) => Turn::Lost(error),
        }
    }
}

/// However the future ends, dropped or run to its end, every subscription
/// hears of it.
impl Drop for Driver {
    fn drop(&mut self) {
        self.shared.end(&mut self.channels);
    }
}

fn flight(statements: &[String]) -> Result<Flight, FlightError> {
    let mut flight = Flight::new();
    for sql in statements {
        // The names have no NUL, and nothing else can be wrong.
        let statement = Statement::new(sql.as_str(), []).map_err(|_| FlightError::NotifyChannel)?;
        flight.execute(&Arc::new(statement), &Params::new())?;
    }
    Ok(flight)
}

/// `time` after `start`. A time that no clock holds, with which an option may
/// say never, is as good as thirty years.
fn after(start: Instant, time: Duration) -> Instant {
    const NEVER: Duration = Duration::from_secs(30 * 365 * 24 * 60 * 60);
    start + time.min(NEVER)
}

/// How long to wait before each attempt to connect.
struct Pauses {
    first: Duration,
    longest: Duration,
    steady: Duration,
    /// The attempts since the last connection that held.
    tried: u32,
}

impl Pauses {
    fn new(options: &Options) -> Pauses {
        Pauses {
            first: options.first_pause,
            longest: options.longest_pause,
            steady: options.steady,
            tried: 0,
        }
    }

    /// The pause before the attempt that is made now.
    fn next(&mut self) -> Duration {
        let pause = self.whole();
        self.tried = self.tried.saturating_add(1);
        // The keys of a `RandomState` differ from one to the next and from
        // process to process, which is all that is asked of them here.
        let random = RandomState::new().hash_one(self.tried);
        cut(pause, random)
    }

    /// The pause before a part of it is cut off.
    fn whole(&self) -> Duration {
        match self.tried.checked_sub(1) {
            None => Duration::ZERO,
            Some(doubled) => {
                let factor = 1_u32.checked_shl(doubled).unwrap_or(u32::MAX);
                self.first.saturating_mul(factor).min(self.longest)
            }
        }
    }

    /// A connection was lost that had listened for `time`.
    fn listened(&mut self, time: Duration) {
        if time >= self.steady {
            self.tried = 0;
        }
    }
}

/// Cuts from nothing to a half off `pause`, by a number of 64 random bits.
fn cut(pause: Duration, random: u64) -> Duration {
    let part = random as f64 / u64::MAX as f64;
    pause - pause.mul_f64(part / 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pauses_double_up_to_the_longest_and_begin_again() {
        let mut pauses = Pauses::new(&Options::default());
        let whole = |pauses: &mut Pauses| {
            let whole = pauses.whole();
            let cut = pauses.next();
            assert!(whole / 2 <= cut && cut <= whole, "{cut:?} of {whole:?}");
            whole.as_millis()
        };
        let expected = [0, 100, 200, 400, 800, 1_600, 3_200, 6_400, 10_000, 10_000];
        for expected in expected {
            assert_eq!(whole(&mut pauses), expected);
        }
        // Lost too early: it goes on where it was.
        pauses.listened(Duration::from_millis(9_999));
        assert_eq!(whole(&mut pauses), 10_000);
        pauses.listened(Duration::from_secs(10));
        assert_eq!([(); 3].map(|()| whole(&mut pauses)), [0, 100, 200]);
        pauses.tried = u32::MAX;
        assert_eq!([(); 2].map(|()| whole(&mut pauses)), [10_000; 2]);
    }

    #[test]
    fn a_pause_loses_at_most_a_half() {
        let pause = Duration::from_secs(8);
        assert_eq!(cut(pause, 0), pause);
        assert_eq!(cut(pause, u64::MAX), pause / 2);
        assert_eq!(cut(Duration::ZERO, 17), Duration::ZERO);
        assert_eq!(cut(Duration::MAX, 0), Duration::MAX);
        assert!(cut(Duration::MAX, u64::MAX) >= Duration::MAX / 2);
    }

    /// Two processes that lose the same server do not come back in step.
    #[test]
    fn the_cuts_differ() {
        let cuts: std::collections::BTreeSet<Duration> = (0..64)
            .map(|_| {
                let mut pauses = Pauses::new(&Options::default());
                pauses.tried = 20;
                pauses.next()
            })
            .collect();
        assert!(cuts.len() > 32, "{cuts:?}");
    }
}
