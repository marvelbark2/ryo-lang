//! Which channels are listened on, for whom, and what each subscriber is to
//! be told: the part of the listener that has no socket and no clock.
//!
//! One flight is under way at a time. Between two flights the difference
//! between what is wanted and what the server does is worked out anew, so
//! subscriptions that come and go meanwhile need no states of their own.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::Event;
use super::mailbox::Mailbox;

pub(super) struct Channels {
    all: BTreeMap<Arc<str>, Channel>,
    /// The channels for which the server may have to be told something.
    /// Every other one is as it is wanted, or in the flight under way.
    open: BTreeSet<Arc<str>>,
    /// The channels in the flight under way.
    asked: Vec<Arc<str>>,
    /// The most notifications held back for one channel.
    held: usize,
}

struct Channel {
    subscribers: Vec<Subscriber>,
    server: Server,
}

struct Subscriber {
    mailbox: Arc<Mailbox>,
    /// It had its [`Event::Listening`].
    told: bool,
}

/// What the server does for a channel, as far as it has said so.
enum Server {
    /// Nothing.
    Silent,
    /// It was asked to listen.
    Starting(Held),
    Listening,
    /// It was asked to stop.
    Stopping,
}

/// What came for a channel before the server confirmed it.
#[derive(Default)]
struct Held {
    events: Vec<Event>,
    /// More came than is held.
    more: bool,
}

impl Channels {
    pub(super) fn new(held: usize) -> Channels {
        Channels {
            all: BTreeMap::new(),
            open: BTreeSet::new(),
            asked: Vec::new(),
            held,
        }
    }

    pub(super) fn join(&mut self, name: Arc<str>, mailbox: Arc<Mailbox>) {
        let channel = self.all.entry(Arc::clone(&name)).or_insert(Channel {
            subscribers: Vec::new(),
            server: Server::Silent,
        });
        let told = matches!(channel.server, Server::Listening);
        if told {
            mailbox.push(Event::Listening);
        }
        channel.subscribers.push(Subscriber { mailbox, told });
        self.open.insert(name);
    }

    pub(super) fn leave(&mut self, name: &Arc<str>, mailbox: &Arc<Mailbox>) {
        if let Some(channel) = self.all.get_mut(name) {
            let subscribers = &mut channel.subscribers;
            subscribers.retain(|subscriber| !Arc::ptr_eq(&subscriber.mailbox, mailbox));
            if !subscribers.is_empty() {
                return;
            }
            if let Server::Silent = channel.server {
                // There is nothing to ask for. Without a connection nobody
                // asks either, for as long as the server is away.
                self.all.remove(name);
                self.open.remove(name);
            } else {
                self.open.insert(Arc::clone(name));
            }
        }
    }

    /// The statements that make the server do what is wanted, in the order of
    /// the names; none if it does. To be called while no flight is under way;
    /// if there are statements, they are the next one.
    pub(super) fn ask(&mut self) -> Vec<String> {
        debug_assert!(self.asked.is_empty(), "a flight is under way");
        let mut statements = Vec::new();
        for name in std::mem::take(&mut self.open) {
            let Some(channel) = self.all.get_mut(&name) else {
                continue;
            };
            let command = match (&channel.server, channel.subscribers.is_empty()) {
                (Server::Silent, true) => {
                    self.all.remove(&name);
                    continue;
                }
                (Server::Silent, false) => {
                    channel.server = Server::Starting(Held::default());
                    "LISTEN"
                }
                (Server::Listening, true) => {
                    channel.server = Server::Stopping;
                    "UNLISTEN"
                }
                (Server::Listening, false) | (Server::Starting(_) | Server::Stopping, _) => {
                    continue;
                }
            };
            statements.push(format!("{command} \"{}\"", name.replace('"', "\"\"")));
            self.asked.push(name);
        }
        statements
    }

    /// The server did what the flight under way asked for.
    pub(super) fn confirmed(&mut self) {
        for name in std::mem::take(&mut self.asked) {
            let Some(channel) = self.all.get_mut(&name) else {
                continue;
            };
            match std::mem::replace(&mut channel.server, Server::Silent) {
                Server::Starting(held) => {
                    channel.server = Server::Listening;
                    channel.start(held);
                }
                Server::Stopping | Server::Silent => {}
                Server::Listening => channel.server = Server::Listening,
            }
            // Someone may have come or gone since the flight was sent.
            self.open.insert(name);
        }
    }

    /// A notification came. One for a channel that nobody confirmed or wants is
    /// dropped: whoever subscribes to it is told where to begin.
    pub(super) fn notify(&mut self, name: &str, payload: &str, process_id: i32) {
        let Some(channel) = self.all.get_mut(name) else {
            return;
        };
        let event = || Event::Notification {
            payload: payload.into(),
            process_id,
        };
        match &mut channel.server {
            Server::Listening => channel.tell(&event()),
            Server::Starting(held) if held.events.len() < self.held => held.events.push(event()),
            Server::Starting(held) => held.more = true,
            Server::Silent | Server::Stopping => {}
        }
    }

    /// The session is over, and with it all that the server did.
    pub(super) fn lost(&mut self) {
        self.asked.clear();
        self.all
            .retain(|_, channel| !channel.subscribers.is_empty());
        for channel in self.all.values_mut() {
            channel.server = Server::Silent;
        }
        self.open = self.all.keys().cloned().collect();
    }

    /// How many channels it knows.
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.all.len()
    }

    /// Nobody is told anything any more.
    pub(super) fn end(&mut self) {
        let subscribers = self.all.values().flat_map(|channel| &channel.subscribers);
        subscribers.for_each(|subscriber| subscriber.mailbox.end());
        self.all.clear();
        self.open.clear();
        self.asked.clear();
    }
}

impl Channel {
    /// The channel is listened on again, or for the first time.
    fn start(&mut self, held: Held) {
        for subscriber in &mut self.subscribers {
            // Who was told once can only have lost the connection since.
            subscriber.mailbox.push(match subscriber.told {
                true => Event::Gap,
                false => Event::Listening,
            });
            subscriber.told = true;
        }
        held.events.iter().for_each(|event| self.tell(event));
        if held.more {
            self.tell(&Event::Gap);
        }
    }

    fn tell(&self, event: &Event) {
        for subscriber in &self.subscribers {
            subscriber.mailbox.push(event.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::mailbox::tests::{read, said};
    use super::*;

    fn channels() -> Channels {
        Channels::new(3)
    }

    fn join(channels: &mut Channels, name: &str) -> Arc<Mailbox> {
        let mailbox = Arc::new(Mailbox::new(100));
        channels.join(name.into(), Arc::clone(&mailbox));
        mailbox
    }

    fn events(mailbox: &Mailbox) -> Vec<Event> {
        read(mailbox).0
    }

    /// The statements asked for, confirmed at once.
    fn settle(channels: &mut Channels) -> Vec<String> {
        let statements = channels.ask();
        channels.confirmed();
        statements
    }

    #[test]
    fn names_are_quoted() {
        let mut channels = channels();
        for name in ["plain", "Mixed Case", "a\"b", "\"", "é"] {
            join(&mut channels, name);
        }
        let expected = [
            r#"LISTEN """""#,
            r#"LISTEN "Mixed Case""#,
            r#"LISTEN "a""b""#,
            r#"LISTEN "plain""#,
            r#"LISTEN "é""#,
        ];
        assert_eq!(channels.ask(), expected);
    }

    #[test]
    fn the_first_listens_and_the_last_unlistens() {
        let mut channels = channels();
        let (a, b) = (join(&mut channels, "x"), join(&mut channels, "x"));
        assert_eq!(settle(&mut channels), [r#"LISTEN "x""#]);
        let c = join(&mut channels, "x");
        channels.notify("x", "1", 7);
        for mailbox in [&a, &b, &c] {
            assert_eq!(events(mailbox), [Event::Listening, said("1")]);
        }
        channels.leave(&"x".into(), &a);
        channels.leave(&"x".into(), &c);
        assert_eq!(settle(&mut channels), [] as [&str; 0]);
        channels.notify("x", "2", 7);
        channels.leave(&"x".into(), &b);
        assert_eq!(settle(&mut channels), [r#"UNLISTEN "x""#]);
        assert_eq!((events(&a), events(&b)), (vec![], vec![said("2")]));
        assert_eq!(settle(&mut channels), [] as [&str; 0]);
        assert!(channels.all.is_empty());
    }

    /// Gone and back before anything was sent: the server never stopped.
    #[test]
    fn a_channel_that_was_never_given_up_starts_at_once() {
        let mut channels = channels();
        let a = join(&mut channels, "x");
        settle(&mut channels);
        channels.leave(&"x".into(), &a);
        let b = join(&mut channels, "x");
        assert_eq!(events(&b), [Event::Listening]);
        assert_eq!(settle(&mut channels), [] as [&str; 0]);
    }

    /// Back while the server is told to stop: what still comes is from before,
    /// and there is a hole after it.
    #[test]
    fn what_comes_while_a_channel_is_given_up_goes_to_nobody() {
        let mut channels = channels();
        let a = join(&mut channels, "x");
        settle(&mut channels);
        channels.leave(&"x".into(), &a);
        assert_eq!(channels.ask(), [r#"UNLISTEN "x""#]);
        let b = join(&mut channels, "x");
        channels.notify("x", "before", 7);
        channels.confirmed();
        channels.notify("x", "in the hole", 7);
        assert_eq!(channels.ask(), [r#"LISTEN "x""#]);
        channels.notify("x", "after", 7);
        assert_eq!(events(&b), []);
        channels.confirmed();
        assert_eq!(events(&b), [Event::Listening, said("after")]);
    }

    /// Gone while the server is told to listen.
    #[test]
    fn a_channel_nobody_wants_any_more_is_given_up_once_it_is_confirmed() {
        let mut channels = channels();
        let a = join(&mut channels, "x");
        channels.ask();
        channels.leave(&"x".into(), &a);
        channels.confirmed();
        assert_eq!(settle(&mut channels), [r#"UNLISTEN "x""#]);
        assert!(channels.all.is_empty() || settle(&mut channels).is_empty());
        assert!(channels.all.is_empty());
    }

    #[test]
    fn what_comes_early_is_held_for_its_channel_only() {
        let mut channels = channels();
        let a = join(&mut channels, "a");
        settle(&mut channels);
        let b = join(&mut channels, "b");
        channels.ask();
        channels.notify("b", "early", 7);
        channels.notify("a", "at once", 7);
        // It came while the flight was under way.
        let c = join(&mut channels, "b");
        assert_eq!(events(&a), [Event::Listening, said("at once")]);
        assert_eq!((events(&b), events(&c)), (vec![], vec![]));
        channels.confirmed();
        let expected = [Event::Listening, said("early")];
        assert_eq!(
            (&events(&b)[..], &events(&c)[..]),
            (&expected[..], &expected[..])
        );
    }

    #[test]
    fn no_more_is_held_than_the_bound() {
        let mut channels = channels();
        let a = join(&mut channels, "a");
        channels.ask();
        (0..10).for_each(|n| channels.notify("a", &n.to_string(), 7));
        channels.confirmed();
        let expected = [
            Event::Listening,
            said("0"),
            said("1"),
            said("2"),
            Event::Gap,
        ];
        assert_eq!(events(&a), expected);
    }

    #[test]
    fn a_loss_is_one_gap_however_often_it_is_tried() {
        let mut channels = channels();
        let (a, b) = (join(&mut channels, "a"), join(&mut channels, "b"));
        settle(&mut channels);
        let late = join(&mut channels, "c");
        // Lost with `c` asked for, and again with everything asked for.
        channels.ask();
        channels.notify("c", "of the first session", 7);
        channels.lost();
        let new = join(&mut channels, "a");
        channels.notify("a", "of no session", 7);
        channels.ask();
        channels.notify("a", "of the second session", 7);
        channels.lost();
        for mailbox in [&a, &b] {
            assert_eq!(events(mailbox), [Event::Listening]);
        }
        assert_eq!(
            channels.ask(),
            [r#"LISTEN "a""#, r#"LISTEN "b""#, r#"LISTEN "c""#]
        );
        channels.notify("a", "early", 7);
        channels.confirmed();
        assert_eq!(events(&a), [Event::Gap, said("early")]);
        assert_eq!(events(&b), [Event::Gap]);
        assert_eq!(events(&new), [Event::Listening, said("early")]);
        assert_eq!(events(&late), [Event::Listening]);
        // The next loss is another one.
        channels.lost();
        settle(&mut channels);
        assert_eq!(events(&new), [Event::Gap]);
    }

    #[test]
    fn a_channel_given_up_when_the_session_ends_is_forgotten() {
        let mut channels = channels();
        let a = join(&mut channels, "a");
        settle(&mut channels);
        channels.leave(&"a".into(), &a);
        channels.ask();
        channels.lost();
        assert_eq!(settle(&mut channels), [] as [&str; 0]);
        assert!(channels.all.is_empty());
    }
}
