//! The table of channels and the queues against a server that is only a set of
//! channels and a line of what it has said: subscriptions, drops,
//! notifications, answers and losses in any order.
//!
//! What a subscription is owed is worked out from the numbers that were sent
//! to its channel and from what the consumer has read, by the rules in the
//! documentation of the [module](super), not from the state of the table.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use proptest::prelude::*;

use super::Event;
use super::channels::Channels;
use super::mailbox::{Mailbox, tests::read};

const NAMES: [&str; 3] = ["a", "B \"b\"", "c"];

#[derive(Clone, Debug)]
enum Op {
    Subscribe(usize),
    /// Drops the subscription at this index of those that live.
    Leave(prop::sample::Index),
    Read(prop::sample::Index),
    Publish(usize),
    /// The listener asks for what has changed, if no flight is under way.
    Ask,
    /// The server does what it was asked for; the answer is not sent yet.
    Commit,
    /// The server says that it is ready.
    Ready,
    /// The client reads the next message.
    Hear,
    Lose,
    Connect,
}

fn op() -> impl Strategy<Value = Op> {
    let channel = 0..NAMES.len();
    prop_oneof![
        3 => channel.clone().prop_map(Op::Subscribe),
        2 => any::<prop::sample::Index>().prop_map(Op::Leave),
        3 => any::<prop::sample::Index>().prop_map(Op::Read),
        6 => channel.prop_map(Op::Publish),
        5 => Just(Op::Ask),
        5 => Just(Op::Commit),
        5 => Just(Op::Ready),
        8 => Just(Op::Hear),
        1 => Just(Op::Lose),
        3 => Just(Op::Connect),
    ]
}

/// What the server has said and the client has not read.
enum Said {
    Notification(usize, usize),
    Ready,
}

/// One session of the server.
#[derive(Default)]
struct Session {
    listens: BTreeSet<usize>,
    /// The flight under way: whether to listen, and on which channel.
    asked: Option<Vec<(bool, usize)>>,
    flight: Flight,
    line: VecDeque<Said>,
}

/// How far the server is with the flight under way.
#[derive(Default, PartialEq)]
enum Flight {
    #[default]
    Sent,
    /// It was committed.
    Done,
    /// The client was told, and may not have read it.
    Answered,
}

struct Subscriber {
    channel: usize,
    mailbox: Arc<Mailbox>,
    /// How many were sent to the channel at the moment from which on nothing
    /// may be missing without a word: when the server began to listen, or for
    /// one that came later, when it came. Known once the first event is there.
    from: Option<usize>,
    begun: bool,
    /// The number of the last notification.
    last: Option<usize>,
    /// The next notification has at most this number, if it is known: one more
    /// than the last, or what was sent when the consumer read that something
    /// may be missing.
    most: usize,
    gaps: usize,
    /// The losses for which it is owed a gap, and whether the last of them has
    /// not been made good yet.
    losses: usize,
    lost: bool,
}

struct World {
    table: Channels,
    places: usize,
    session: Option<Session>,
    /// How many were sent to each channel.
    sent: [usize; NAMES.len()],
    /// How many had been when the server last began to listen on it.
    listened: [usize; NAMES.len()],
    subscribers: Vec<Subscriber>,
    /// Every consumer reads whatever there is at once.
    eager: bool,
}

impl World {
    /// `held` is the most that is held back for a channel, `places` those of a
    /// queue.
    fn new(held: usize, places: usize, eager: bool) -> World {
        World {
            table: Channels::new(held),
            places,
            session: None,
            sent: [0; NAMES.len()],
            listened: [0; NAMES.len()],
            subscribers: Vec::new(),
            eager,
        }
    }

    fn run(&mut self, op: &Op) {
        match op {
            Op::Subscribe(channel) => {
                let mailbox = Arc::new(Mailbox::new(self.places));
                self.table
                    .join(NAMES[*channel].into(), Arc::clone(&mailbox));
                self.subscribers.push(Subscriber {
                    channel: *channel,
                    // The server listens on the channel already.
                    from: mailbox.has_mail().then_some(self.sent[*channel]),
                    mailbox,
                    begun: false,
                    last: None,
                    most: 0,
                    gaps: 0,
                    losses: 0,
                    lost: false,
                });
            }
            Op::Leave(index) if !self.subscribers.is_empty() => {
                let index = index.index(self.subscribers.len());
                let gone = self.subscribers.swap_remove(index);
                self.table.leave(&NAMES[gone.channel].into(), &gone.mailbox);
            }
            Op::Read(index) if !self.subscribers.is_empty() => {
                self.read(index.index(self.subscribers.len()));
            }
            Op::Leave(_) | Op::Read(_) => {}
            Op::Publish(channel) => {
                let number = self.sent[*channel];
                self.sent[*channel] += 1;
                if let Some(session) = &mut self.session
                    && session.listens.contains(channel)
                {
                    session.line.push_back(Said::Notification(*channel, number));
                }
            }
            Op::Ask => self.ask(),
            Op::Commit => {
                if let Some(session) = &mut self.session
                    && let Some(asked) = &session.asked
                    && session.flight == Flight::Sent
                {
                    session.flight = Flight::Done;
                    for (listen, channel) in asked {
                        // Nothing is asked for twice.
                        let changed = match listen {
                            true => {
                                self.listened[*channel] = self.sent[*channel];
                                session.listens.insert(*channel)
                            }
                            false => session.listens.remove(channel),
                        };
                        assert!(changed, "{} {}", listen, NAMES[*channel]);
                    }
                }
            }
            Op::Ready => {
                if let Some(session) = &mut self.session
                    && session.flight == Flight::Done
                {
                    session.flight = Flight::Answered;
                    session.line.push_back(Said::Ready);
                }
            }
            Op::Hear => self.hear(),
            Op::Lose => {
                if self.session.take().is_some() {
                    self.table.lost();
                    for subscriber in &mut self.subscribers {
                        // Its first event may be unread; it was promised.
                        if subscriber.from.is_some() && !subscriber.lost {
                            subscriber.losses += 1;
                            subscriber.lost = true;
                        }
                    }
                }
            }
            Op::Connect => {
                self.session.get_or_insert_default();
            }
        }
        if self.eager {
            (0..self.subscribers.len()).for_each(|index| self.read(index));
        }
        if self.session.is_none() {
            let wanted: BTreeSet<usize> = self.subscribers.iter().map(|s| s.channel).collect();
            assert_eq!(self.table.len(), wanted.len(), "nothing is kept for nobody");
        }
    }

    fn ask(&mut self) {
        let Some(session) = &mut self.session else {
            return;
        };
        if session.asked.is_some() {
            return;
        }
        let statements = self.table.ask();
        let parse = |statement: &String| {
            let (command, name) = statement.split_once(' ').unwrap();
            let name = name.strip_prefix('"').unwrap().strip_suffix('"').unwrap();
            let name = name.replace("\"\"", "\"");
            let channel = NAMES.iter().position(|known| *known == name).unwrap();
            assert!(command == "LISTEN" || command == "UNLISTEN", "{command}");
            (command == "LISTEN", channel)
        };
        if !statements.is_empty() {
            session.asked = Some(statements.iter().map(parse).collect());
            session.flight = Flight::Sent;
        }
    }

    fn hear(&mut self) {
        let Some(session) = &mut self.session else {
            return;
        };
        match session.line.pop_front() {
            None => {}
            Some(Said::Notification(channel, number)) => {
                self.table
                    .notify(NAMES[channel], &format!("{channel} {number}"), 7);
            }
            Some(Said::Ready) => {
                let asked = session.asked.take().unwrap();
                self.table.confirmed();
                for subscriber in &mut self.subscribers {
                    if asked.contains(&(true, subscriber.channel)) {
                        subscriber.lost = false;
                        let listened = self.listened[subscriber.channel];
                        subscriber.from.get_or_insert(listened);
                    }
                }
            }
        }
    }

    /// The consumer reads all that it can, and each event must be right.
    fn read(&mut self, index: usize) {
        let subscriber = &mut self.subscribers[index];
        let events = read(&subscriber.mailbox).0;
        // A gap needs no place.
        assert!(events.len() <= self.places.saturating_add(1), "{events:?}");
        let side_by_side = |two: &[Event]| two == [Event::Gap, Event::Gap];
        assert!(!events.windows(2).any(side_by_side), "{events:?}");
        for event in events {
            match event {
                Event::Listening => {
                    assert!(!subscriber.begun, "a second beginning");
                    subscriber.begun = true;
                    subscriber.most = subscriber.from.expect("a beginning that nothing led to");
                }
                Event::Gap => {
                    assert!(subscriber.begun, "a gap before the beginning");
                    subscriber.gaps += 1;
                    // One at the end takes in what is lost until it is read.
                    // Who reads at once has it for a loss of the connection
                    // only, and that ended when the server listened again.
                    subscriber.most = match self.eager {
                        true => self.listened[subscriber.channel],
                        false => self.sent[subscriber.channel],
                    };
                }
                Event::Notification { payload, .. } => {
                    assert!(subscriber.begun, "a notification before the beginning");
                    let (channel, number) = payload.split_once(' ').unwrap();
                    assert_eq!(channel, subscriber.channel.to_string());
                    let number: usize = number.parse().unwrap();
                    let least = subscriber.last.map_or(0, |last| last + 1);
                    assert!(
                        (least..=subscriber.most).contains(&number),
                        "{number} is not from {least} to {}",
                        subscriber.most
                    );
                    subscriber.last = Some(number);
                    subscriber.most = number + 1;
                }
            }
        }
    }

    /// Everything that is under way comes to its end, and each subscription
    /// hears the next notification.
    fn settle(&mut self) {
        for _ in 0..3 {
            for op in [Op::Connect, Op::Ask, Op::Commit, Op::Ready] {
                self.run(&op);
            }
            while self.session.as_ref().is_some_and(|s| !s.line.is_empty()) {
                self.run(&Op::Hear);
            }
        }
        (0..self.subscribers.len()).for_each(|index| self.read(index));
        for channel in 0..NAMES.len() {
            self.run(&Op::Publish(channel));
            self.run(&Op::Hear);
        }
        (0..self.subscribers.len()).for_each(|index| self.read(index));
        let mut wanted = BTreeMap::new();
        for subscriber in &self.subscribers {
            let last = self.sent[subscriber.channel] - 1;
            assert_eq!(subscriber.last, Some(last), "the last one came");
            if self.eager {
                assert_eq!(subscriber.gaps, subscriber.losses, "one gap for a loss");
            }
            *wanted.entry(subscriber.channel).or_insert(0) += 1;
        }
        let listens = &self.session.as_ref().unwrap().listens;
        assert!(
            listens.iter().eq(wanted.keys()),
            "{listens:?}, not {wanted:?}"
        );
        assert_eq!(self.table.len(), wanted.len());
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// A consumer that reads at once: one gap for each loss, and nothing else
    /// is missing.
    #[test]
    fn who_reads_is_owed_one_gap_for_a_loss(ops in prop::collection::vec(op(), 0..120)) {
        let mut world = World::new(usize::MAX, usize::MAX, true);
        ops.iter().for_each(|op| world.run(op));
        world.settle();
    }

    /// One that reads now and then, with a short queue: whatever is missing, a
    /// gap stands there.
    #[test]
    fn who_is_slow_is_told_where_something_is_missing(
        held in 0_usize..4,
        places in 1_usize..8,
        ops in prop::collection::vec(op(), 0..160),
    ) {
        let mut world = World::new(held, places, false);
        ops.iter().for_each(|op| world.run(op));
        world.settle();
    }
}
